// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/ui_settings.rs.
use super::*;
use crate::state::AppState;
use tauri::{Manager, State};

/// Reads settings and pushes them to process-level consumers. When values differ from the
/// in-process ones (e.g. first start on a new device) `apply` rebuilds ORT sessions (CoreML
/// 0.4-1.2 s per model); the frontend calls this at mount, so a sync run would stall the first
/// frame. Runs on the blocking pool; the JSON is tiny.
#[tauri::command(rename_all = "camelCase")]
pub async fn get_ui_settings(app: tauri::AppHandle) -> hifishifter_kernel::config::UiSettings {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        ui_settings::get_ui_settings(state)
    })
    .await
    {
        Ok(result) => result,
        Err(join_error) => {
            log::error!("get_ui_settings join failed: {join_error}");
            hifishifter_kernel::config::UiSettings::default()
        }
    }
}

/// Merges, persists and pushes settings; an EP / stretch-algorithm change also invalidates all
/// clip caches and rebuilds the timeline snapshot and metronome click table. Blocking pool,
/// same reason as `get_ui_settings`.
#[tauri::command(rename_all = "camelCase")]
pub async fn save_ui_settings(
    app: tauri::AppHandle,
    settings: serde_json::Value,
) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        ui_settings::save_ui_settings(state, settings)
    })
    .await
    {
        Ok(result) => result,
        Err(join_error) => serde_json::json!({
            "ok": false,
            "error": format!("Failed to join save-settings task: {join_error}"),
        }),
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn ui_kv_dump(state: State<'_, AppState>) -> std::collections::BTreeMap<String, String> {
    common::guarded("ui_kv_dump", || ui_settings::ui_kv_dump(state))
}

#[tauri::command(rename_all = "camelCase")]
pub fn ui_kv_put(
    state: State<'_, AppState>,
    patch: std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    common::guarded("ui_kv_put", || ui_settings::ui_kv_put(state, patch))
}

#[tauri::command(rename_all = "camelCase")]
pub fn ui_kv_delete(
    state: State<'_, AppState>,
    keys: Vec<String>,
) -> std::collections::BTreeMap<String, String> {
    common::guarded("ui_kv_delete", || ui_settings::ui_kv_delete(state, keys))
}
