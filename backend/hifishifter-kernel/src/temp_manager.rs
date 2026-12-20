//! Unified temporary-file management.
//!
//! All HiFiShifter temp files live under `%TEMP%/hifishifter/`; leftovers from the previous
//! run are cleaned at startup.

use std::fs;
use std::path::{Path, PathBuf};

/// Returns the unified temp directory `%TEMP%/hifishifter/`.
///
/// Created if missing.
pub fn hifishifter_temp_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("hifishifter");
    fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败: {e}"))?;
    Ok(dir)
}

/// Deletes the old temp file before a new synth temp WAV is created.
///
/// `old_path` is the previous path stored in `runtime.synthesized_wav_path`.
pub fn remove_old_synth_temp(old_path: Option<&str>) {
    if let Some(p) = old_path {
        let path = Path::new(p);
        if path.exists() {
            match fs::remove_file(path) {
                Ok(()) => {
                    log::warn!(
                        "[temp_manager] removed stale synth temp file: {}",
                        path.display()
                    );
                }
                Err(e) => {
                    log::warn!(
                        "[temp_manager] failed to remove stale synth temp file: {} — {}",
                        path.display(),
                        e
                    );
                }
            }
        }
    }
}

/// Cleans leftover temp files at startup. Scope:
/// - `%TEMP%/hifishifter/synth_*.wav` (derived cache, removed unconditionally);
/// - `%TEMP%/hifishifter/glue_*.wav` and `import_*.*`, only when older than 7 days (saved
///   projects may reference them as clip sources);
/// - `%TEMP%/hs_vslib_*.wav` (vslib crash leftovers).
///
/// Drag-drop import (`import_audio_bytes`) now writes to a persistent directory (see
/// `crate::media_paths`); only historical `import_*` leftovers are cleaned here.
/// Does not block: spawns a background thread.
pub fn cleanup_stale_temp_files() {
    std::thread::spawn(|| {
        let mut total_removed = 0u64;
        let mut total_bytes = 0u64;

        // 1. Clean synth_* under %TEMP%/hifishifter/, plus glue_* / import_* older than 7 days
        if let Ok(hs_dir) = hifishifter_temp_dir() {
            // synth_* is a derived cache (rebuildable), safe to remove unconditionally.
            let (removed, bytes) = cleanup_dir_by_prefix(&hs_dir, &["synth_"]);
            total_removed += removed;
            total_bytes += bytes;
            // glue_* and import_* may be referenced by saved projects as clip sources, so only
            // stale ones are removed (by file age).
            let (removed, bytes) =
                cleanup_dir_by_prefix_older_than(&hs_dir, &["glue_", "import_"], 7 * 24 * 3600);
            total_removed += removed;
            total_bytes += bytes;
        }

        // 2. Clean hs_vslib_*.wav under %TEMP% (process crash leftovers)
        let sys_temp = std::env::temp_dir();
        let (removed, bytes) = cleanup_dir_by_prefix(&sys_temp, &["hs_vslib_"]);
        total_removed += removed;
        total_bytes += bytes;

        if total_removed > 0 {
            log::warn!(
                "[temp_manager] startup cleanup finished: removed {} stale temp files, freed {:.1} KB",
                total_removed,
                total_bytes as f64 / 1024.0,
            );
        }
    });
}

/// Scans a directory and deletes files whose name starts with the prefix and whose mtime is
/// older than `max_age_sec` seconds. `max_age_sec = 0` means no age limit.
///
/// Returns `(files deleted, bytes freed)`.
fn cleanup_dir_by_prefix_older_than(dir: &Path, prefixes: &[&str], max_age_sec: u64) -> (u64, u64) {
    let mut removed = 0u64;
    let mut bytes = 0u64;

    let entries = match fs::read_dir(dir) {
        Ok(v) => v,
        Err(_) => return (0, 0),
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n,
            None => continue,
        };
        if !prefixes.iter().any(|prefix| file_name.starts_with(prefix)) {
            continue;
        }
        if max_age_sec > 0 {
            let age_ok = entry
                .metadata()
                .ok()
                .and_then(|meta| meta.modified().ok())
                .and_then(|mtime| mtime.elapsed().ok())
                .map(|elapsed| elapsed.as_secs() > max_age_sec)
                .unwrap_or(false);
            if !age_ok {
                continue;
            }
        }
        if let Ok(meta) = entry.metadata() {
            bytes += meta.len();
        }
        match fs::remove_file(&path) {
            Ok(()) => {
                removed += 1;
            }
            Err(e) => {
                // Per-file failures must be rate limited: a locked or permission-denied
                // directory would fail every entry and flood the log.
                crate::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "temp_manager.cleanup-failed",
                    format_args!("[temp_manager] cleanup failed: {} — {}", path.display(), e),
                );
            }
        }
    }

    (removed, bytes)
}

/// Scans a directory and deletes files whose name starts with the prefix.
///
/// Returns `(files deleted, bytes freed)`.
fn cleanup_dir_by_prefix(dir: &Path, prefixes: &[&str]) -> (u64, u64) {
    cleanup_dir_by_prefix_older_than(dir, prefixes, 0)
}

#[cfg(test)]
mod tests {
    use super::{cleanup_dir_by_prefix, cleanup_dir_by_prefix_older_than};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime};

    /// One directory per test (process id + counter avoids parallel clashes); cleaned on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "hifishifter-temp-manager-test-{}-{}-{label}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_file(dir: &Path, name: &str, bytes: usize) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, vec![0u8; bytes]).unwrap();
        path
    }

    /// Moves the file's mtime back to simulate a stale leftover.
    fn age_file(path: &Path, age: Duration) {
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }

    #[test]
    fn prefix_cleanup_removes_only_matching_files_and_reports_bytes() {
        let scratch = Scratch::new("prefix");
        let synth = write_file(scratch.path(), "synth_a.wav", 100);
        let other = write_file(scratch.path(), "other.wav", 7);
        fs::create_dir_all(scratch.path().join("synth_dir")).unwrap();

        let (removed, bytes) = cleanup_dir_by_prefix(scratch.path(), &["synth_"]);
        assert_eq!((removed, bytes), (1, 100));
        assert!(!synth.exists(), "匹配前缀的文件应被删除");
        assert!(other.exists(), "不匹配的文件必须保留");
        assert!(
            scratch.path().join("synth_dir").is_dir(),
            "目录即使名字匹配也不能被当作文件删除"
        );
    }

    #[test]
    fn the_age_filter_keeps_recent_files_and_removes_old_ones() {
        let scratch = Scratch::new("age");
        let old = write_file(scratch.path(), "glue_old.wav", 40);
        let recent = write_file(scratch.path(), "glue_recent.wav", 40);
        age_file(&old, Duration::from_secs(8 * 24 * 3600));

        let (removed, bytes) =
            cleanup_dir_by_prefix_older_than(scratch.path(), &["glue_"], 7 * 24 * 3600);
        assert_eq!((removed, bytes), (1, 40));
        assert!(!old.exists(), "超过 7 天的 glue_ 残留应被删除");
        assert!(recent.exists(), "新文件必须保留（可能仍被已保存工程引用）");
    }

    #[test]
    fn a_zero_max_age_disables_the_age_filter() {
        let scratch = Scratch::new("zero-age");
        let fresh = write_file(scratch.path(), "import_fresh.wav", 12);

        let (removed, _) = cleanup_dir_by_prefix_older_than(scratch.path(), &["import_"], 0);
        assert_eq!(removed, 1, "max_age_sec = 0 表示不限龄");
        assert!(!fresh.exists());
    }

    #[test]
    fn a_missing_directory_is_not_an_error() {
        let scratch = Scratch::new("missing");
        let absent = scratch.path().join("does-not-exist");
        assert_eq!(cleanup_dir_by_prefix(&absent, &["synth_"]), (0, 0));
    }
}
