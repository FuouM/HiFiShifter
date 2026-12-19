//! Characterization of the `app_config.json` contract shared by the app, the plugin
//! and the frontend (`persistUiSettings`).
//!
//! `defaults.json` pins every settings key with its default value, so a renamed field,
//! a lost `rename_all` or a changed default shows up as a diff. The legacy fixture pins
//! what an old file loads to through the public `load_*` functions, read-time
//! migrations included. Regenerate after an intended change with
//! `HFS_UPDATE_CONFIG_GOLDENS=1 cargo test -p hifishifter-kernel --test app_config_golden`
//! and review the diff: it is what users' existing settings turn into.

use hifishifter_kernel::config::{
    load_auto_backup_settings, load_export_settings, load_frontend_prefs, load_recent,
    load_recording_settings, load_ui_settings, load_window_state, save_auto_backup_settings,
    save_export_settings, save_recent, save_recording_settings, save_ui_settings,
    save_window_state, AutoBackupSettings, ExportSettings, RecordingSettings, UiSettings,
    WindowState,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config")
}

/// A config directory owned by one test; removed when dropped.
struct ConfigDir(PathBuf);

impl ConfigDir {
    fn new(test: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "hifishifter-config-golden-{test}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for ConfigDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every persisted section as the app reads it back.
fn loaded(dir: &Path) -> Value {
    json!({
        "recent": load_recent(dir),
        "ui": load_ui_settings(dir),
        "export": load_export_settings(dir),
        "auto_backup": load_auto_backup_settings(dir),
        "recording": load_recording_settings(dir),
        "window": load_window_state(dir),
        "frontend_prefs": load_frontend_prefs(dir),
    })
}

fn assert_or_write_golden(file_name: &str, actual: &Value) {
    let path = fixtures_dir().join(file_name);
    let rendered = format!("{}\n", serde_json::to_string_pretty(actual).unwrap());
    if std::env::var("HFS_UPDATE_CONFIG_GOLDENS").as_deref() == Ok("1") {
        std::fs::write(&path, &rendered).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "missing golden {}: {e}. Regenerate with HFS_UPDATE_CONFIG_GOLDENS=1 \
             cargo test -p hifishifter-kernel --test app_config_golden",
            path.display()
        )
    });
    assert_eq!(
        on_disk.replace("\r\n", "\n"),
        rendered,
        "settings no longer match {}. If intended, regenerate with \
         HFS_UPDATE_CONFIG_GOLDENS=1 and review the diff",
        path.display()
    );
}

/// The full settings surface: key names and default values.
#[test]
fn defaults_serialize_to_the_pinned_surface() {
    let defaults = json!({
        "ui": UiSettings::default(),
        "export": ExportSettings::default(),
        "auto_backup": AutoBackupSettings::default(),
        "recording": RecordingSettings::default(),
        "window": WindowState::default(),
    });
    assert_or_write_golden("defaults.json", &defaults);
}

/// An empty config directory reads as the defaults.
#[test]
fn a_missing_config_file_reads_as_the_defaults() {
    let dir = ConfigDir::new("missing");
    let read = loaded(&dir.0);
    assert_eq!(read["ui"], json!(UiSettings::default()));
    assert_eq!(read["export"], json!(ExportSettings::default()));
    assert_eq!(read["auto_backup"], json!(AutoBackupSettings::default()));
    assert_eq!(read["recording"], json!(RecordingSettings::default()));
}

/// An old file with stale defaults, out-of-range values and an unknown key loads to
/// the pinned settings: migrations applied, values clamped, unknown key dropped.
#[test]
fn a_legacy_config_file_loads_to_its_golden() {
    let dir = ConfigDir::new("legacy");
    std::fs::copy(
        fixtures_dir().join("legacy-app_config.json"),
        dir.0.join("app_config.json"),
    )
    .unwrap();
    assert_or_write_golden("legacy-app_config.loaded.json", &loaded(&dir.0));
}

/// Saving what was loaded and loading it again is a fixed point.
#[test]
fn saving_loaded_settings_changes_nothing() {
    let dir = ConfigDir::new("resave");
    std::fs::copy(
        fixtures_dir().join("legacy-app_config.json"),
        dir.0.join("app_config.json"),
    )
    .unwrap();
    let first = loaded(&dir.0);
    save_recent(&dir.0, &load_recent(&dir.0));
    save_ui_settings(&dir.0, &load_ui_settings(&dir.0));
    save_export_settings(&dir.0, &load_export_settings(&dir.0));
    save_auto_backup_settings(&dir.0, &load_auto_backup_settings(&dir.0));
    save_recording_settings(&dir.0, &load_recording_settings(&dir.0));
    save_window_state(&dir.0, &load_window_state(&dir.0));
    assert_eq!(loaded(&dir.0), first);
}
