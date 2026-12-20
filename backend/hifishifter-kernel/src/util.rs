//! Domain-independent helpers.
//!
//! The atomic replace lives here because both `config/store.rs` (`app_config.json`) and
//! `log_settings.rs` (`log_settings.json`) need it on Windows; the log policy is read before
//! the UI and cannot depend on `config`.

pub fn beat_to_sec(beat: f64, bpm: f64) -> f64 {
    let bpm = if bpm.is_finite() && bpm > 0.0 {
        bpm
    } else {
        120.0
    };
    beat * 60.0 / bpm
}

pub fn clamp11(x: f32) -> f32 {
    x.clamp(-1.0, 1.0)
}

pub fn quantize_i64(x: f64, scale: f64) -> i64 {
    if !x.is_finite() {
        return 0;
    }
    (x * scale).round() as i64
}

pub fn quantize_u32(x: f64, scale: f64) -> u32 {
    if !x.is_finite() {
        return 0;
    }
    let v = (x * scale).round();
    if v <= 0.0 {
        0
    } else if v > (u32::MAX as f64) {
        u32::MAX
    } else {
        v as u32
    }
}

/// Atomically replaces the target file with the temp file. A plain `fs::rename` cannot be used
/// on Windows (it refuses to overwrite, and remove-then-rename leaves a window with no target
/// file when two processes save). `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` is atomic within a
/// volume; `fs::rename` is atomic elsewhere.
pub fn replace_file_atomically(
    tmp: &std::path::Path,
    target: &std::path::Path,
) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};

        let wide = |path: &std::path::Path| -> Vec<u16> {
            path.as_os_str().encode_wide().chain(Some(0)).collect()
        };
        let tmp_wide = wide(tmp);
        let target_wide = wide(target);
        // SAFETY: both buffers are NUL-terminated wide strings that outlive this call.
        let moved = unsafe {
            MoveFileExW(
                PCWSTR(tmp_wide.as_ptr()),
                PCWSTR(target_wide.as_ptr()),
                MOVEFILE_REPLACE_EXISTING,
            )
        };
        if moved.is_ok() {
            return Ok(());
        }
        // MOVEFILE_REPLACE_EXISTING also works when the target is missing, but fall back to rename
        // once: MoveFileEx can fail on some network/removable volumes where rename works.
        std::fs::rename(tmp, target)
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(tmp, target)
    }
}

#[cfg(test)]
mod atomic_replace_tests {
    use super::replace_file_atomically;

    #[test]
    fn replacing_an_existing_file_keeps_it_readable() {
        let dir = std::env::temp_dir().join(format!(
            "hfs-atomic-replace-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("settings.json");
        let tmp = dir.join("settings.json.tmp");
        std::fs::write(&target, "old").unwrap();
        std::fs::write(&tmp, "new").unwrap();
        replace_file_atomically(&tmp, &target).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert!(!tmp.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
