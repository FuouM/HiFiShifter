//! Log initialisation for the mobile surface (mobile has no `main.rs`); idempotent.
//!
//! Design notes: docs/backend/src-tauri/platform/logging.md

use std::sync::Once;

use crate::logging::{choice_from_args, init_logging, LogFileChoice};

static INIT: Once = Once::new();

/// Idempotent initialisation; a no-op on the desktop path.
pub fn init() {
    INIT.call_once(|| {
        // Mobile has no command-line arguments, so the default tier applies and logs go to
        // `app_paths::log_dir()`.
        let args: Vec<String> = std::env::args().collect();
        init_logging(choice_from_args(&args), &args);
        if crate::platform::is_mobile() {
            // One "where are we" line, visible in `adb logcat`.
            log::info!(
                "mobile surface: os={:?} log_dir={:?}",
                crate::platform::os(),
                crate::logging::log_dir()
            );
        }
    });
}

/// Mobile log outlet: hands the current log directory to "export diagnostics" (`share` does
/// the handing over).
pub fn log_dir_for_export() -> Option<std::path::PathBuf> {
    crate::logging::log_dir().map(std::path::Path::to_path_buf)
}

/// Desktop `--log-file` semantics do not apply on mobile; an explicit entry for future settings.
pub fn set_choice(choice: LogFileChoice) {
    // Only the first initialisation takes effect (`Once`); run-time changes use `log_settings`.
    let _ = choice;
}
