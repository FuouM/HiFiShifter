//! Read/write of `log_settings.json`: a light log-policy file separate from `UiSettings`.
//!
//! Design notes: docs/backend/hifishifter-kernel/log_settings.md

use crate::log_policy::{LogVerbosity, DEFAULT_VERBOSITY, POLICY_VERSION};
use crate::sync::MutexExt;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// File-name constant: defined only here (a static gate checks it).
pub const LOG_SETTINGS_FILE_NAME: &str = "log_settings.json";

/// In-process write lock; across processes the exclusive file lock `log_settings.json.lock`
/// serializes writers.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogSettingsFile {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub verbosity: LogVerbosity,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
    /// Reserved for a future "temporary elevation auto-reverts"; not enabled yet.
    #[serde(default)]
    pub temporary_until: Option<String>,
    #[serde(default)]
    pub last_session_id: Option<String>,
}

fn default_schema_version() -> u32 {
    POLICY_VERSION
}

impl Default for LogSettingsFile {
    fn default() -> Self {
        Self {
            schema_version: POLICY_VERSION,
            verbosity: DEFAULT_VERBOSITY,
            updated_at: None,
            updated_by: None,
            temporary_until: None,
            last_session_id: None,
        }
    }
}

/// Settings file path: the same user config directory as `app_config.json` (shared by both
/// hosts). If the user directory cannot be resolved it falls back to the system temp
/// directory: an imperfect policy beats a plugin that cannot start.
pub fn settings_path() -> PathBuf {
    base_dir().join(LOG_SETTINGS_FILE_NAME)
}

fn base_dir() -> PathBuf {
    crate::app_paths::config_dir().unwrap_or_else(|| {
        std::env::temp_dir()
            .join(crate::app_paths::PRODUCT_DIR.to_lowercase())
            .join("config")
    })
}

/// Pure parsing: unit tests cover missing / corrupt / invalid / future-version files without
/// touching the real user directory.
pub fn parse(contents: &str) -> LogSettingsFile {
    match serde_json::from_str::<LogSettingsFile>(contents) {
        Ok(file) if file.schema_version == POLICY_VERSION => {
            // serde errors on unknown enum values; they fall through to the Low fallback below.
            file
        }
        Ok(_) => {
            eprintln!(
                "hifishifter: {LOG_SETTINGS_FILE_NAME} has an unsupported schemaVersion; using {DEFAULT_VERBOSITY:?}"
            );
            LogSettingsFile::default()
        }
        Err(error) => {
            eprintln!(
                "hifishifter: {LOG_SETTINGS_FILE_NAME} unreadable ({error}); using {DEFAULT_VERBOSITY:?}"
            );
            LogSettingsFile::default()
        }
    }
}

pub fn load_from(dir: &Path) -> LogSettingsFile {
    let path = dir.join(LOG_SETTINGS_FILE_NAME);
    match std::fs::read_to_string(&path) {
        Ok(contents) => parse(&contents),
        Err(_) => LogSettingsFile::default(),
    }
}

/// Missing / corrupt / invalid files all yield Low and never silently keep a stale bad value.
pub fn load_or_default() -> LogSettingsFile {
    load_from(&base_dir())
}

/// Takes the in-process write lock plus the cross-process exclusive file lock.
///
/// The standalone app and the plugin inside REAPER may change the level at the same time, so
/// both layers are needed (same discipline as `config/store.rs::update_config`). The lock file itself
/// is never read or written.
fn with_write_lock<F, T>(dir: &Path, f: F) -> T
where
    F: FnOnce() -> T,
{
    let _guard = WRITE_LOCK.lock_or_recover();
    let _file_lock = acquire_lock(dir);
    f()
}

fn acquire_lock(dir: &Path) -> Option<std::fs::File> {
    let _ = std::fs::create_dir_all(dir);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("{LOG_SETTINGS_FILE_NAME}.lock")))
        .ok()?;
    file.lock().ok().map(|()| file)
}

/// Writes to disk (atomic replace). `save` is the only disk entry for UI level changes;
/// returns a structured error for the command layer to report.
pub fn save(verbosity: LogVerbosity) -> Result<LogSettingsFile, String> {
    save_to(&base_dir(), verbosity)
}

pub fn save_to(dir: &Path, verbosity: LogVerbosity) -> Result<LogSettingsFile, String> {
    // The error carries the path: "create config dir failed: Permission denied" alone does not
    // say where it tried to write (e.g. an unwritable temp dir after the config dir failed to
    // resolve).
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("create config dir failed: {} ({e})", dir.display()))?;
    with_write_lock(dir, || write_settings(dir, verbosity))
}

fn write_settings(dir: &Path, verbosity: LogVerbosity) -> Result<LogSettingsFile, String> {
    let current = load_from(dir);
    let mut file = current.clone();
    file.schema_version = POLICY_VERSION;
    file.verbosity = verbosity;
    file.updated_at = Some(crate::logfile::now_timestamp());
    file.updated_by = Some("ui".to_owned());
    file.last_session_id = Some(crate::log_policy::session_id().to_owned());
    // Temporary elevation is not enabled, but the reserved field must not keep a stale value.
    file.temporary_until = None;
    let data = serde_json::to_string_pretty(&file)
        .map_err(|e| format!("serialize log settings failed: {e}"))?;
    let target = dir.join(LOG_SETTINGS_FILE_NAME);
    let tmp = dir.join(format!("{LOG_SETTINGS_FILE_NAME}.tmp"));
    std::fs::write(&tmp, &data)
        .map_err(|e| format!("write log settings failed: {} ({e})", tmp.display()))?;
    match crate::util::replace_file_atomically(&tmp, &target) {
        Ok(()) => Ok(file),
        Err(error) => {
            let _ = std::fs::remove_file(&tmp);
            Err(format!("replace log settings failed: {error}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hfs-log-settings-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_missing_file_yields_the_low_default() {
        let dir = temp("missing");
        assert_eq!(load_from(&dir).verbosity, LogVerbosity::Low);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn damaged_and_invalid_values_fall_back_to_low() {
        assert_eq!(parse("{not json").verbosity, LogVerbosity::Low);
        assert_eq!(
            parse(r#"{"schemaVersion":1,"verbosity":"loud"}"#).verbosity,
            LogVerbosity::Low
        );
        assert_eq!(
            parse(r#"{"schemaVersion":1,"verbosity":"off"}"#).verbosity,
            LogVerbosity::Off
        );
        assert_eq!(
            parse(r#"{"schemaVersion":99,"verbosity":"high"}"#).verbosity,
            LogVerbosity::Low
        );
    }

    #[test]
    fn unknown_fields_are_ignored_for_forward_compatibility() {
        let parsed =
            parse(r#"{"schemaVersion":1,"verbosity":"medium","futureFlag":true,"updatedAt":"x"}"#);
        assert_eq!(parsed.verbosity, LogVerbosity::Medium);
        assert_eq!(parsed.updated_at.as_deref(), Some("x"));
    }

    #[test]
    fn saving_atomically_replaces_the_file_and_is_readable_immediately() {
        let dir = temp("atomic");
        save_to(&dir, LogVerbosity::Off).unwrap();
        assert_eq!(load_from(&dir).verbosity, LogVerbosity::Off);
        save_to(&dir, LogVerbosity::High).unwrap();
        let file = load_from(&dir);
        assert_eq!(file.verbosity, LogVerbosity::High);
        assert_eq!(file.updated_by.as_deref(), Some("ui"));
        assert_eq!(file.temporary_until, None);
        assert!(
            !dir.join(format!("{LOG_SETTINGS_FILE_NAME}.tmp")).exists(),
            "临时文件必须已替换走"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_independent_directories_do_not_overwrite_each_other() {
        let first = temp("first");
        let second = temp("second");
        save_to(&first, LogVerbosity::Off).unwrap();
        save_to(&second, LogVerbosity::High).unwrap();
        assert_eq!(load_from(&first).verbosity, LogVerbosity::Off);
        assert_eq!(load_from(&second).verbosity, LogVerbosity::High);
        let _ = std::fs::remove_dir_all(&first);
        let _ = std::fs::remove_dir_all(&second);
    }
}
