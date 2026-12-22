//! Disk-writer thread of the render cache.
//!
//! Design notes: docs/backend/hifishifter-kernel/render_cache/writer.md

use crate::sync::MutexExt;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use super::format::EntryKind;
use super::store::Store;

/// An entry waiting to be written (PCM already in memory, only I/O pending).
pub struct PendingEntry {
    pub kind: EntryKind,
    pub hash: u64,
    pub sample_rate: u32,
    pub project_id: u64,
    pub take_id: Option<String>,
    pub primary: Arc<Vec<f32>>,
    pub secondary: Option<Arc<Vec<f32>>>,
    pub bytes: u64,
}

enum Job {
    /// Write one entry.
    Write(PendingEntry),
    /// Evict oldest first down to the watermark.
    Evict,
    /// Delete entries older than the given age (0 = no age limit).
    Prune { max_age_secs: u64 },
    /// Drain acknowledgement (sync point before exit flush and before cleanup).
    Flush(Sender<()>),
}

/// Job channel of the writer thread. Wrapped in a `Mutex` rather than holding the `Sender`
/// statically: `Sender`'s `Sync` impl varies across std versions (one send per clip, so
/// contention is negligible).
static SENDER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();

fn sender() -> &'static Mutex<Sender<Job>> {
    SENDER.get_or_init(|| {
        let (tx, rx) = channel::<Job>();
        // A spawn failure must not panic: degrade to memory-only; `enqueue`'s send then fails and
        // takes the existing "writer thread is gone" path.
        if let Err(error) = std::thread::Builder::new()
            .name("render-cache-writer".to_string())
            .spawn(move || writer_loop(rx))
        {
            log::error!(
                "[render_cache] writer thread spawn failed ({}); staying memory-only",
                error
            );
            // rx is dropped here: every later send fails and takes the degraded path.
        }
        Mutex::new(tx)
    })
}

/// Queues an entry for writing (non-blocking; silently dropped if the thread died).
pub fn enqueue(entry: PendingEntry) {
    let tx = sender().lock_or_recover();
    if tx.send(Job::Write(entry)).is_err() {
        log::warn!("[render_cache] writer thread is gone; dropping pending entry");
    }
}

/// Requests a capacity eviction.
pub fn enqueue_evict() {
    let tx = sender().lock_or_recover();
    let _ = tx.send(Job::Evict);
}

/// Requests an age-based cleanup.
pub fn enqueue_prune(max_age_secs: u64) {
    let tx = sender().lock_or_recover();
    let _ = tx.send(Job::Prune { max_age_secs });
}

/// Waits for the queue to drain (with timeout); returns whether it drained in time.
pub fn flush_blocking(timeout: Duration) -> bool {
    let (ack_tx, ack_rx) = channel::<()>();
    {
        let tx = sender().lock_or_recover();
        if tx.send(Job::Flush(ack_tx)).is_err() {
            return false;
        }
    }
    matches!(ack_rx.recv_timeout(timeout), Ok(()))
}

fn writer_loop(rx: std::sync::mpsc::Receiver<Job>) {
    // Lazy init: measure directory usage on the first write, then maintain incrementally.
    let mut total_bytes: Option<u64> = None;

    while let Ok(job) = rx.recv() {
        match job {
            Job::Write(entry) => {
                let snapshot = super::runtime_snapshot();
                if !snapshot.enabled {
                    continue;
                }
                let store = Store::new(snapshot.base_dir.clone());
                let entry_bytes = entry.bytes;
                match store.write(
                    entry.kind,
                    entry.hash,
                    entry.sample_rate,
                    entry.project_id,
                    entry.take_id.as_deref(),
                    entry.primary.as_slice(),
                    entry.secondary.as_deref().map(|v| v.as_slice()),
                ) {
                    Ok(written) => {
                        super::note_stored();
                        let total = total_bytes.get_or_insert_with(|| store.total_bytes());
                        *total = total.saturating_add(written.max(entry_bytes));
                        if snapshot.max_size_bytes > 0 && *total > snapshot.max_size_bytes {
                            // Evict down to 90% so every write does not trigger an eviction.
                            let target = snapshot.max_size_bytes / 10 * 9;
                            let (files, freed) = store.evict_to(target);
                            if files > 0 {
                                log::warn!(
                                    "[render_cache] evicted {files} entries ({:.1} MB) to respect the {} MB budget",
                                    freed as f64 / (1024.0 * 1024.0),
                                    snapshot.max_size_bytes / (1024 * 1024)
                                );
                            }
                            *total = store.total_bytes();
                        }
                    }
                    Err(e) => {
                        super::note_write_error();
                        log::warn!("[render_cache] write failed ({:?}): {e}", entry.kind);
                        // Write failure (read-only dir, disk full, permissions): degrade to
                        // memory-only; the next entry is still attempted.
                        total_bytes = None;
                    }
                }
            }
            Job::Evict => {
                let snapshot = super::runtime_snapshot();
                let store = Store::new(snapshot.base_dir.clone());
                if snapshot.max_size_bytes > 0 {
                    let (files, freed) = store.evict_to(snapshot.max_size_bytes / 10 * 9);
                    if files > 0 {
                        log::warn!(
                            "[render_cache] eviction removed {files} entries ({:.1} MB)",
                            freed as f64 / (1024.0 * 1024.0)
                        );
                    }
                }
                total_bytes = Some(store.total_bytes());
            }
            Job::Prune { max_age_secs } => {
                let snapshot = super::runtime_snapshot();
                let store = Store::new(snapshot.base_dir.clone());
                let (files, freed) = store.prune_older_than(max_age_secs);
                if files > 0 {
                    log::warn!(
                        "[render_cache] pruned {files} stale entries ({:.1} MB) older than {} days",
                        freed as f64 / (1024.0 * 1024.0),
                        max_age_secs / 86_400
                    );
                }
                total_bytes = Some(store.total_bytes());
            }
            Job::Flush(ack) => {
                let _ = ack.send(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The writer thread must exist and acknowledge a flush. `flush_blocking` is the exit-path
    /// sync point: if the thread is dead it times out and pending entries are lost.
    #[test]
    fn the_writer_thread_starts_and_acknowledges_a_flush() {
        assert!(
            flush_blocking(Duration::from_secs(5)),
            "render-cache writer thread did not acknowledge flush"
        );
    }
}
