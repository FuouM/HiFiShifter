//! Disk storage layer of the render cache: directory layout, atomic writes, scan and cleanup.
//!
//! Design notes: docs/backend/hifishifter-kernel/render_cache/store.md

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::format::{self, EntryKind, LoadedEntry};

/// Directory generation.
pub const DIR_VERSION: &str = "v1";

const ENTRY_SUFFIX: &str = ".hsrc";
const TMP_SUFFIX: &str = ".hsrc.tmp";

/// A cache entry on disk (scan result, header metadata only).
#[derive(Debug, Clone)]
pub struct ScannedEntry {
    pub path: PathBuf,
    pub kind: EntryKind,
    pub bytes: u64,
    pub modified: Option<SystemTime>,
    pub project_id: u64,
    pub sample_rate: u32,
}

impl ScannedEntry {
    /// File age in seconds; `None` when the modification time is unreadable.
    pub fn age_secs(&self) -> Option<u64> {
        self.modified
            .and_then(|m| SystemTime::now().duration_since(m).ok())
            .map(|d| d.as_secs())
    }
}

/// Directory scan statistics.
#[derive(Debug, Default, Clone)]
pub struct ScanReport {
    pub entries: Vec<ScannedEntry>,
    /// Files removed because they could not be parsed (corrupt / half-written / old generation).
    pub dropped_corrupt: u64,
    /// Leftover `*.tmp` files removed.
    pub dropped_tmp: u64,
}

impl ScanReport {
    pub fn total_bytes(&self) -> u64 {
        self.entries.iter().map(|e| e.bytes).sum()
    }
}

/// Storage handle for one generation directory (stateless, cheap to construct).
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// `base` is the cache root (e.g. `<app_cache_dir>/hifishifter/render_cache`).
    pub fn new(base: PathBuf) -> Self {
        Self {
            root: base.join(DIR_VERSION),
        }
    }

    /// Ensures the three kind directories exist.
    pub fn ensure_dirs(&self) -> io::Result<()> {
        for kind in [
            EntryKind::Rendered,
            // Deprecated but still part of cleanup/stats: tension files written by old versions
            // must be reclaimable, or they would occupy disk forever.
            EntryKind::DeprecatedTension,
            EntryKind::Noise,
        ] {
            fs::create_dir_all(self.kind_dir(kind))?;
        }
        Ok(())
    }

    fn kind_dir(&self, kind: EntryKind) -> PathBuf {
        self.root.join(kind.dir_name())
    }

    /// Entry file path.
    pub fn path_for(&self, kind: EntryKind, hash: u64) -> PathBuf {
        self.kind_dir(kind)
            .join(format!("{:02x}", (hash >> 56) & 0xFF))
            .join(format!("{hash:016x}{ENTRY_SUFFIX}"))
    }

    /// Tries to read an entry.
    ///
    /// Any failure (missing, truncated, bad checksum, hash/sample-rate mismatch) returns `None`
    /// and deletes the corrupt file: self-healing means "treat as a miss and re-render"; errors
    /// must never reach the render or playback chain.
    pub fn load(
        &self,
        kind: EntryKind,
        hash: u64,
        expected_sample_rate: u32,
        verify_checksum: bool,
    ) -> Option<LoadedEntry> {
        let path = self.path_for(kind, hash);
        let file = File::open(&path).ok()?;
        // The declared payload length is bounded by the real file size: frames/payload_bytes are
        // unverified header fields and self-consistent garbage would make read_entry attempt a
        // huge allocation (failure aborts the process). Treat as corrupt and re-render instead.
        let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut reader = BufReader::with_capacity(256 * 1024, file);
        match format::read_entry(
            &mut reader,
            hash,
            expected_sample_rate,
            crate::synth_clip_cache::RENDER_PIPELINE_VERSION,
            verify_checksum,
            Some(file_len),
        ) {
            Ok(loaded) => {
                if loaded.header.kind != kind {
                    log::warn!(
                        "[render_cache] kind mismatch at {} (expected {:?}, got {:?}); dropping",
                        path.display(),
                        kind,
                        loaded.header.kind
                    );
                    let _ = fs::remove_file(&path);
                    return None;
                }
                Some(loaded)
            }
            Err(e) => {
                log::warn!(
                    "[render_cache] dropping unreadable entry {}: {e}",
                    path.display()
                );
                let _ = fs::remove_file(&path);
                None
            }
        }
    }

    /// Atomically writes an entry: `<hash>.hsrc.tmp` -> `<hash>.hsrc`.
    ///
    /// Returns the bytes written. A crash leaves at most a `.tmp` file, reclaimed by scan/startup
    /// cleanup.
    pub fn write(
        &self,
        kind: EntryKind,
        hash: u64,
        sample_rate: u32,
        project_id: u64,
        take_id: Option<&str>,
        primary: &[f32],
        secondary: Option<&[f32]>,
    ) -> io::Result<u64> {
        let path = self.path_for(kind, hash);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut tmp_os = path.clone().into_os_string();
        tmp_os.push(TMP_SUFFIX);
        let tmp = PathBuf::from(tmp_os);

        {
            let file = File::create(&tmp)?;
            let mut writer = BufWriter::with_capacity(1024 * 1024, file);
            format::write_entry(
                &mut writer,
                kind,
                sample_rate,
                hash,
                project_id,
                crate::synth_clip_cache::RENDER_PIPELINE_VERSION,
                take_id,
                primary,
                secondary,
            )?;
            writer.flush()?;
        }
        let bytes_written = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);

        // rename overwrites an existing target (MoveFileExW(REPLACE_EXISTING) on Windows), so do
        // not delete the old file first: that would leave a window where the entry is missing
        // (concurrent reads miss) and lose both copies if rename fails after the delete.
        fs::rename(&tmp, &path)?;
        Ok(bytes_written)
    }

    /// Scans all entries (header metadata) and cleans corrupt files and `.tmp` leftovers.
    ///
    /// Low-frequency paths only (stats, eviction, cleanup); the hit hot path does point reads.
    pub fn scan(&self) -> ScanReport {
        let mut report = ScanReport::default();
        for kind in [
            EntryKind::Rendered,
            // Deprecated but still part of cleanup/stats: tension files written by old versions
            // must be reclaimable, or they would occupy disk forever.
            EntryKind::DeprecatedTension,
            EntryKind::Noise,
        ] {
            self.scan_kind_dir(kind, &mut report);
        }
        report
    }

    fn scan_kind_dir(&self, kind: EntryKind, report: &mut ScanReport) {
        let dir = self.kind_dir(kind);
        let Ok(shards) = fs::read_dir(&dir) else {
            return;
        };
        for shard in shards.flatten() {
            let shard_path = shard.path();
            if !shard_path.is_dir() {
                continue;
            }
            let Ok(files) = fs::read_dir(&shard_path) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if !path.is_file() {
                    continue;
                }
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.ends_with(TMP_SUFFIX) {
                    if fs::remove_file(&path).is_ok() {
                        report.dropped_tmp += 1;
                    }
                    continue;
                }
                if !name.ends_with(ENTRY_SUFFIX) {
                    continue;
                }
                let bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
                let modified = file.metadata().ok().and_then(|m| m.modified().ok());
                match File::open(&path)
                    .and_then(|f| format::read_header_only(&mut BufReader::new(f)))
                {
                    Ok((_kind, sample_rate, _frames, _hash, project_id, _pipeline)) => {
                        report.entries.push(ScannedEntry {
                            path,
                            kind,
                            bytes,
                            modified,
                            project_id,
                            sample_rate,
                        });
                    }
                    Err(e) => {
                        log::warn!(
                            "[render_cache] dropping corrupt entry {}: {e}",
                            path.display()
                        );
                        if fs::remove_file(&path).is_ok() {
                            report.dropped_corrupt += 1;
                        }
                    }
                }
            }
        }
    }

    /// Current bytes used by the directory (metadata only, no header reads; writer watermark).
    pub fn total_bytes(&self) -> u64 {
        let mut total = 0u64;
        for kind in [
            EntryKind::Rendered,
            // Deprecated but still part of cleanup/stats: tension files written by old versions
            // must be reclaimable, or they would occupy disk forever.
            EntryKind::DeprecatedTension,
            EntryKind::Noise,
        ] {
            total += dir_bytes(&self.kind_dir(kind));
        }
        total
    }

    /// Clears all entries (incl. `.tmp` leftovers), returning `(files, bytes)`.
    pub fn clear_all(&self) -> (u64, u64) {
        let mut files = 0u64;
        let mut bytes = 0u64;
        for kind in [
            EntryKind::Rendered,
            // Deprecated but still part of cleanup/stats: tension files written by old versions
            // must be reclaimable, or they would occupy disk forever.
            EntryKind::DeprecatedTension,
            EntryKind::Noise,
        ] {
            let (f, b) = clear_dir(&self.kind_dir(kind));
            files += f;
            bytes += b;
        }
        (files, bytes)
    }

    /// Deletes entries matching a predicate, returning `(files, bytes)`.
    pub fn clear_matching(&self, mut predicate: impl FnMut(&ScannedEntry) -> bool) -> (u64, u64) {
        let report = self.scan();
        let mut files = 0u64;
        let mut bytes = 0u64;
        for entry in report.entries {
            if !predicate(&entry) {
                continue;
            }
            match fs::remove_file(&entry.path) {
                Ok(()) => {
                    files += 1;
                    bytes += entry.bytes;
                }
                Err(e) => {
                    // Per-file failures must be rate-limited: eviction deletes in batches and one
                    // permission problem would fail every entry; it is worth one look only.
                    crate::log_limiter::emit_limited_key(
                        log::Level::Warn,
                        "render_cache.remove-failed",
                        format_args!(
                            "[render_cache] failed to remove {}: {e}",
                            entry.path.display()
                        ),
                    );
                }
            }
        }
        (files, bytes)
    }

    /// Evicts oldest first until total usage is within `target_bytes`.
    ///
    /// Returns `(files deleted, bytes freed)`. Low priority: candidates are sorted by mtime
    /// ascending (approximate LRU, since read hits touch mtime) and deleted only down to the
    /// watermark.
    pub fn evict_to(&self, target_bytes: u64) -> (u64, u64) {
        let report = self.scan();
        let mut total = report.total_bytes();
        if total <= target_bytes {
            return (0, 0);
        }
        let mut entries = report.entries;
        entries.sort_by_key(|e| e.modified.unwrap_or(SystemTime::UNIX_EPOCH));

        let mut files = 0u64;
        let mut bytes = 0u64;
        for entry in entries {
            if total <= target_bytes {
                break;
            }
            if fs::remove_file(&entry.path).is_ok() {
                files += 1;
                bytes += entry.bytes;
                total = total.saturating_sub(entry.bytes);
            }
        }
        (files, bytes)
    }

    /// Deletes entries not written for more than `max_age_secs` (0 = no age limit).
    pub fn prune_older_than(&self, max_age_secs: u64) -> (u64, u64) {
        if max_age_secs == 0 {
            return (0, 0);
        }
        self.clear_matching(|entry| {
            entry
                .age_secs()
                .map(|age| age > max_age_secs)
                .unwrap_or(false)
        })
    }
}

fn dir_bytes(dir: &Path) -> u64 {
    let Ok(shards) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for shard in shards.flatten() {
        let path = shard.path();
        if path.is_dir() {
            if let Ok(files) = fs::read_dir(&path) {
                for file in files.flatten() {
                    total += file.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
        } else {
            total += shard.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    total
}

fn clear_dir(dir: &Path) -> (u64, u64) {
    let Ok(shards) = fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut files = 0u64;
    let mut bytes = 0u64;
    for shard in shards.flatten() {
        let path = shard.path();
        if path.is_dir() {
            if let Ok(inner) = fs::read_dir(&path) {
                for file in inner.flatten() {
                    let file_path = file.path();
                    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
                    if file_path.is_file() && fs::remove_file(&file_path).is_ok() {
                        files += 1;
                        bytes += size;
                    }
                }
            }
            let _ = fs::remove_dir(&path);
        } else {
            let size = shard.metadata().map(|m| m.len()).unwrap_or(0);
            if fs::remove_file(&path).is_ok() {
                files += 1;
                bytes += size;
            }
        }
    }
    (files, bytes)
}

#[cfg(test)]
mod tests;
