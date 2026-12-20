// Command wrappers split out of the `commands.rs` facade; logic stays in
// commands/diagnostics.rs.
//
// The diagnostics bundle export (log reading, zip, inference benchmark; possibly tens of
// seconds) runs on the blocking pool; the output-path dialog is a separate sync command.
use super::*;
use crate::state::AppState;
use tauri::{Manager, State};

#[tauri::command(rename_all = "camelCase")]
pub fn open_log_folder(app: tauri::AppHandle) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "open_log_folder",
            serde_json::json!({ "ok": false, "error": "panic in command: open_log_folder" }),
            || diagnostics::open_log_folder(app),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn pick_diagnostics_output_path(
    app: tauri::AppHandle,
    dialog_title: Option<String>,
) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        common::guard_command(
            "pick_diagnostics_output_path",
            serde_json::json!({ "ok": false, "error": "panic in command: pick_diagnostics_output_path" }),
            || diagnostics::pick_diagnostics_output_path(&app, dialog_title),
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("pick_diagnostics_output_path task failed: {error}") })
    })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn export_diagnostics(
    app: tauri::AppHandle,
    output_path: String,
    frontend_settings: Option<serde_json::Value>,
) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        diagnostics::export_diagnostics(state, output_path, frontend_settings)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => serde_json::json!({
            "ok": false,
            "error": format!("Failed to join export task: {error}"),
        }),
    }
}

/// View > Layout > "Export layout...": native save dialog plus backend file write (the
/// WebView intercepts `<a download>`, see `commands/json_export.rs`).
#[tauri::command(rename_all = "camelCase")]
pub async fn export_layout_json(app: tauri::AppHandle, json: String) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        common::guard_command(
            "export_layout_json",
            serde_json::json!({ "ok": false, "error": "panic in command: export_layout_json" }),
            || {
                json_export::export_json_file(
                    &app,
                    json,
                    "hifishifter-layout.json",
                    "Export layout",
                    "layout",
                )
            },
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("export_layout_json task failed: {error}") })
    })
}

/// View > Appearance > "Export": save the current theme as JSON. Shares the layout export
/// implementation; the default file name comes from the frontend (user-named, may be non-ASCII).
#[tauri::command(rename_all = "camelCase")]
pub async fn export_theme_json(
    app: tauri::AppHandle,
    json: String,
    default_file_name: String,
) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        common::guard_command(
            "export_theme_json",
            serde_json::json!({ "ok": false, "error": "panic in command: export_theme_json" }),
            || {
                let file_name = if default_file_name.trim().is_empty() {
                    "hifishifter-theme.json".to_string()
                } else {
                    default_file_name
                };
                json_export::export_json_file(&app, json, &file_name, "Export theme", "theme")
            },
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("export_theme_json task failed: {error}") })
    })
}

/// Vibrato preset manager > "Export...": save the current preset as JSON.
///
/// Shares `json_export::export_json_file` with the layout / theme export. Command names are
/// the stable invoke contract, hence one command per call site and a single implementation.
#[tauri::command(rename_all = "camelCase")]
pub async fn export_vibrato_presets_json(
    app: tauri::AppHandle,
    json: String,
    default_file_name: String,
) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        common::guard_command(
            "export_vibrato_presets_json",
            serde_json::json!({ "ok": false, "error": "panic in command: export_vibrato_presets_json" }),
            || {
                let file_name = if default_file_name.trim().is_empty() {
                    "hifishifter-vibrato-preset.json".to_string()
                } else {
                    default_file_name
                };
                json_export::export_json_file(
                    &app,
                    json,
                    &file_name,
                    "Export vibrato preset",
                    "vibrato_presets",
                )
            },
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("export_vibrato_presets_json task failed: {error}") })
    })
}

/// Frontend forwards invoke failures / global exceptions to the backend log (fire-and-forget).
#[tauri::command(rename_all = "camelCase")]
pub fn log_frontend_error(
    message: String,
    detail: Option<String>,
    level: Option<String>,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "log_frontend_error",
            serde_json::json!({ "ok": false, "error": "panic in command: log_frontend_error" }),
            || diagnostics::log_frontend_error(message, detail, level),
        )
    }
}
