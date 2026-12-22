//! `app_config.json` persistence: `AppConfig`, load / save / update under the two-layer lock.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/store.md

use super::settings::{AutoBackupSettings, ExportSettings, RecordingSettings};
use super::ui_settings::UiSettings;
use super::window_state::{merge_window_state, sanitize_window_state, WindowState};
use crate::sync::MutexExt;
use crate::util::replace_file_atomically;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

#[derive(serde::Serialize, serde::Deserialize, Default, Clone, Debug)]
struct AppConfig {
    #[serde(default)]
    recent: Vec<String>,
    #[serde(default)]
    ui: UiSettings,
    #[serde(default)]
    export: ExportSettings,
    #[serde(default)]
    auto_backup: AutoBackupSettings,
    #[serde(default)]
    recording: RecordingSettings,
    #[serde(default)]
    window: WindowState,
    /// Frontend preferences (the former `hifishifter.*` `localStorage` keys), a separate
    /// top-level field managed only by the KV commands (see the docs page).
    #[serde(default)]
    frontend_prefs: std::collections::BTreeMap<String, String>,
}

impl AppConfig {
    /// Config migration at the read boundary (idempotent); not in `normalized()` (see the docs
    /// page).
    fn migrated(mut self) -> Self {
        self.ui.render_cache.migrate_admission_policy();
        self.ui.channel_import_policy.migrate_tolerance();
        self
    }
}

fn load_config(config_dir: &Path) -> AppConfig {
    let path = config_dir.join("app_config.json");
    let Ok(data) = fs::read_to_string(&path) else {
        return AppConfig::default();
    };
    match serde_json::from_str::<AppConfig>(&data) {
        Ok(cfg) => cfg.migrated(),
        Err(e) => {
            // A parse failure must not silently fall back to defaults: that would drop every
            // user setting.
            log::error!("app_config.json parse failed ({e}); trying .bak fallback");
            let bak = config_dir.join("app_config.json.bak");
            if let Ok(bak_data) = fs::read_to_string(&bak) {
                if let Ok(cfg) = serde_json::from_str::<AppConfig>(&bak_data) {
                    return cfg.migrated();
                }
            }
            AppConfig::default()
        }
    }
}

// The atomic write of `app_config.json` shares one implementation with `log_settings.json`,
// so the Windows `MoveFileExW` semantics live in one place.

/// In-process serialization lock of config read-modify-write. Cross-process serialization is
/// added by [`acquire_config_file_lock`]; both layers are needed.
static CONFIG_WRITE: Mutex<()> = Mutex::new(());

/// Cross-process config write lock: an exclusive file lock on `app_config.json.lock`. On a
/// file system without lock support, log and continue without it.
fn acquire_config_file_lock(config_dir: &Path) -> Option<std::fs::File> {
    let path = config_dir.join("app_config.json.lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .ok()?;
    match file.lock() {
        Ok(()) => Some(file),
        Err(error) => {
            log::warn!(
                "app_config cross-process lock unavailable ({error}); continuing without it"
            );
            None
        }
    }
}

/// One read-modify-write inside the two locks; every `save_*` goes through it. The file lock
/// is taken **before** the load and released on return.
fn update_config(config_dir: &Path, update: impl FnOnce(&mut AppConfig)) {
    let _guard = CONFIG_WRITE.lock_or_recover();
    let _cross_process = acquire_config_file_lock(config_dir);
    let mut cfg = load_config(config_dir);
    update(&mut cfg);
    save_config(config_dir, &cfg);
}

fn save_config(config_dir: &Path, cfg: &AppConfig) {
    let path = config_dir.join("app_config.json");
    if let Ok(data) = serde_json::to_string_pretty(cfg) {
        // Atomic write: temp file then replace, so an interrupted process leaves no half JSON
        // that would silently reset all settings on the next start.
        let tmp = config_dir.join("app_config.json.tmp");
        match fs::write(&tmp, &data).and_then(|()| replace_file_atomically(&tmp, &path)) {
            Ok(()) => {
                // Keep the last good copy for recovery when parsing fails.
                let _ = fs::write(config_dir.join("app_config.json.bak"), &data);
            }
            Err(e) => {
                log::error!("app_config.json save failed: {e}");
                let _ = fs::remove_file(&tmp);
            }
        }
    }
}

pub fn load_window_state(config_dir: &Path) -> WindowState {
    let ws = load_config(config_dir).window;
    sanitize_window_state(ws)
}

pub fn save_window_state(config_dir: &Path, ws: &WindowState) {
    update_config(config_dir, |cfg| {
        cfg.window = merge_window_state(cfg.window.clone(), ws.clone());
    });
}

pub fn load_recent(config_dir: &Path) -> Vec<String> {
    load_config(config_dir).recent
}

/// Writes the recent project list to the config dir (failures ignored); other fields such as
/// the UI settings are preserved.
pub fn save_recent(config_dir: &Path, recent: &[String]) {
    update_config(config_dir, |cfg| cfg.recent = recent.to_vec());
}

pub fn load_ui_settings(config_dir: &Path) -> UiSettings {
    load_config(config_dir).ui
}

pub fn save_ui_settings(config_dir: &Path, ui: &UiSettings) {
    update_config(config_dir, |cfg| cfg.ui = ui.clone());
}

/// One read-modify-write of the UI settings inside the two locks, returning the final value
/// written. `f` receives the **current** `cfg.ui` inside the lock (see the docs page).
pub fn update_ui_settings_with(
    config_dir: &Path,
    f: impl FnOnce(UiSettings) -> UiSettings,
) -> UiSettings {
    let mut result: Option<UiSettings> = None;
    update_config(config_dir, |cfg| {
        let next = f(cfg.ui.clone());
        cfg.ui = next.clone();
        result = Some(next);
    });
    // The closure is always called once, so `result` is always Some; falling back to
    // `load_ui_settings` would drop this patch yet still answer `ok: true`.
    result.expect("update_config must invoke its update closure")
}

pub fn load_export_settings(config_dir: &Path) -> ExportSettings {
    load_config(config_dir).export
}

pub fn save_export_settings(config_dir: &Path, export: &ExportSettings) {
    update_config(config_dir, |cfg| cfg.export = export.clone());
}

pub fn load_auto_backup_settings(config_dir: &Path) -> AutoBackupSettings {
    load_config(config_dir).auto_backup.normalized()
}

pub fn save_auto_backup_settings(config_dir: &Path, settings: &AutoBackupSettings) {
    update_config(config_dir, |cfg| cfg.auto_backup = settings.normalized());
}

// ── Frontend preferences (the former `localStorage` `hifishifter.*` keys) ──
// Stored in the config file so both forms share them; key names keep the original strings.

pub fn load_frontend_prefs(config_dir: &Path) -> std::collections::BTreeMap<String, String> {
    load_config(config_dir).frontend_prefs
}

/// Merges some frontend preferences (only the given keys are overwritten) and returns the full
/// snapshot after writing, so the caller need not read the disk again.
pub fn save_frontend_prefs(
    config_dir: &Path,
    patch: &std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    let mut snapshot = std::collections::BTreeMap::new();
    update_config(config_dir, |cfg| {
        for (key, value) in patch {
            cfg.frontend_prefs.insert(key.clone(), value.clone());
        }
        snapshot = cfg.frontend_prefs.clone();
    });
    snapshot
}

pub fn delete_frontend_prefs(
    config_dir: &Path,
    keys: &[String],
) -> std::collections::BTreeMap<String, String> {
    let mut snapshot = std::collections::BTreeMap::new();
    update_config(config_dir, |cfg| {
        for key in keys {
            cfg.frontend_prefs.remove(key);
        }
        snapshot = cfg.frontend_prefs.clone();
    });
    snapshot
}

pub fn load_recording_settings(config_dir: &Path) -> RecordingSettings {
    load_config(config_dir).recording.normalized()
}

pub fn save_recording_settings(config_dir: &Path, settings: &RecordingSettings) {
    update_config(config_dir, |cfg| cfg.recording = settings.normalized());
}

#[cfg(test)]
mod tests;
