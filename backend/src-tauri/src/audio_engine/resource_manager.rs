use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use super::io::decode_resampled_stereo;
use super::types::{AudioKey, EngineCommand, ResampledStereo};
use hifishifter_kernel::byte_budget_cache::ByteBudgetCache;

/// Maximum number of decoded audio entries to retain in memory.
/// Prevents unbounded RAM growth when many unique sources are loaded.
const MAX_CACHE_ENTRIES: usize = 256;

/// Shared decoded-PCM cache, bounded both by entry count and total bytes.
///
/// Entries are whole-file decoded + resampled stereo f32 buffers, so an
/// entry-count bound alone could hold tens of GB; the byte budget from
/// `HIFISHIFTER_PCM_CACHE_BUDGET_MB` (default 1 GB) keeps RAM in check.
pub(crate) type DecodeCache = ByteBudgetCache<AudioKey, ResampledStereo>;

pub(crate) struct ResourceManager {
    cache: Arc<Mutex<DecodeCache>>,
    inflight: Arc<Mutex<HashSet<AudioKey>>>,
    request_tx: mpsc::Sender<AudioKey>,
}

impl ResourceManager {
    pub(crate) fn new(engine_tx: mpsc::Sender<EngineCommand>) -> Self {
        let cache: Arc<Mutex<DecodeCache>> = Arc::new(Mutex::new(
            // Eviction pins in-use entries: DecodeCache and engine snapshots share one
            // `Arc<Vec<f32>>` (see `ResampledStereo::pcm`). `strong_count > 1` means a
            // snapshot / stretch task still holds it, so evicting frees no memory and forces a
            // re-decode. See `ByteBudgetCache::with_pin`.
            ByteBudgetCache::from_env(MAX_CACHE_ENTRIES)
                .with_pin(|_, v: &ResampledStereo| Arc::strong_count(&v.pcm) > 1),
        ));
        let inflight: Arc<Mutex<HashSet<AudioKey>>> = Arc::new(Mutex::new(HashSet::new()));

        let (request_tx, request_rx) = mpsc::channel::<AudioKey>();

        {
            let cache_for_worker = cache.clone();
            let inflight_for_worker = inflight.clone();
            thread::spawn(move || {
                // Read the env var once before entering the loop
                let debug_commands = hifishifter_kernel::log_policy::probes_enabled();

                while let Ok(key) = request_rx.recv() {
                    let (path, out_rate) = key.clone();
                    let ok = decode_resampled_stereo(path.as_path(), out_rate)
                        .and_then(|v| {
                            let pcm_bytes = v.pcm_bytes();
                            if let Ok(mut m) = cache_for_worker.lock() {
                                // ByteBudgetCache evicts LRU entries beyond the
                                // entry capacity or the byte budget.
                                m.insert(key.clone(), v, pcm_bytes);
                                Some(())
                            } else {
                                None
                            }
                        })
                        .is_some();

                    // Plain boolean check, no system call
                    if !ok && debug_commands {
                        log::error!(
                            "AudioEngine: ResourceManager decode failed: path={} out_rate={} ",
                            path.display(),
                            out_rate
                        );
                    }

                    if let Ok(mut s) = inflight_for_worker.lock() {
                        s.remove(&key);
                    }
                    if ok {
                        let _ = engine_tx.send(EngineCommand::AudioReady { key });
                    }
                }
            });
        }

        Self {
            cache,
            inflight,
            request_tx,
        }
    }

    pub(crate) fn cache(&self) -> &Arc<Mutex<DecodeCache>> {
        &self.cache
    }

    pub(crate) fn get_or_request(&self, path: &Path, out_rate: u32) -> Option<ResampledStereo> {
        // Build the key first
        let key: AudioKey = (PathBuf::from(path), out_rate);

        // 1. In-memory cache first (memory only)
        if let Ok(mut m) = self.cache.lock() {
            if let Some(v) = m.get(&key) {
                return Some(v.clone());
            }
        }

        // 2. Only on a cache miss, check the disk
        if !path.exists() {
            return None;
        }

        let should_enqueue = if let Ok(mut s) = self.inflight.lock() {
            if s.contains(&key) {
                false
            } else {
                s.insert(key.clone());
                true
            }
        } else {
            false
        };

        if should_enqueue {
            let _ = self.request_tx.send(key);
        }

        None
    }
}
