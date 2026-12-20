// Command wrappers split out of the `commands.rs` facade; logic stays in commands/dialogs.rs.
//
// These must be async + spawn_blocking: system file dialogs block (modal message loop) and a
// sync command would stall the IPC thread (deadlock on Android, where it is the main thread).
// Details: docs/backend/src-tauri/commands/dialogs.md.
use super::*;

#[tauri::command(rename_all = "camelCase")]
pub async fn open_audio_dialog(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || dialogs::open_audio_dialog(&app))
        .await
        .unwrap_or_else(|error| {
            serde_json::json!({
                "ok": false,
                "canceled": false,
                "error": format!("open_audio_dialog task failed: {error}"),
            })
        })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn open_audio_dialog_multi(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || dialogs::open_audio_dialog_multi(&app))
        .await
        .unwrap_or_else(|error| {
            serde_json::json!({
                "ok": false,
                "canceled": false,
                "error": format!("open_audio_dialog_multi task failed: {error}"),
            })
        })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn open_audio_dialog_for_source(
    app: tauri::AppHandle,
    source_path: String,
    dialog_title: String,
) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        dialogs::open_audio_dialog_for_source(&app, source_path, dialog_title)
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({
            "ok": false,
            "canceled": false,
            "error": format!("open_audio_dialog_for_source task failed: {error}"),
        })
    })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn pick_output_path(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || dialogs::pick_output_path(&app))
        .await
        .unwrap_or_else(|error| {
            serde_json::json!({
                "ok": false,
                "canceled": false,
                "error": format!("pick_output_path task failed: {error}"),
            })
        })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn pick_directory(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || dialogs::pick_directory(&app))
        .await
        .unwrap_or_else(|error| {
            serde_json::json!({
                "ok": false,
                "canceled": false,
                "error": format!("pick_directory task failed: {error}"),
            })
        })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn open_midi_dialog(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || dialogs::open_midi_dialog(&app))
        .await
        .unwrap_or_else(|error| {
            serde_json::json!({
                "ok": false,
                "canceled": false,
                "error": format!("open_midi_dialog task failed: {error}"),
            })
        })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn pick_midi_output_path(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || dialogs::pick_midi_output_path(&app))
        .await
        .unwrap_or_else(|error| {
            serde_json::json!({
                "ok": false,
                "canceled": false,
                "error": format!("pick_midi_output_path task failed: {error}"),
            })
        })
}

/// Open the system file picker and read the chosen file as base64 (mobile replacement for
/// `<input type="file">`).
#[tauri::command(rename_all = "camelCase")]
pub async fn pick_files_bytes(
    app: tauri::AppHandle,
    extensions: Vec<String>,
    multiple: bool,
    max_bytes: Option<u64>,
) -> serde_json::Value {
    let limit = max_bytes.unwrap_or(8 * 1024 * 1024);
    tauri::async_runtime::spawn_blocking(move || {
        dialogs::pick_files_bytes(&app, extensions, multiple, limit)
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({
            "ok": false,
            "canceled": false,
            "error": format!("pick_files_bytes task failed: {error}"),
        })
    })
}

/// Hand an already written artifact to the user-chosen location (mobile SAF create-document).
///
/// Also async + spawn_blocking: the system "save to" dialog blocks like the commands above.
#[tauri::command(rename_all = "camelCase")]
pub async fn save_output_to_location(app: tauri::AppHandle, path: String) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || dialogs::save_output_to_location(&app, path))
        .await
        .unwrap_or_else(|error| {
            serde_json::json!({
                "ok": false,
                "canceled": false,
                "error": format!("save_output_to_location task failed: {error}"),
            })
        })
}
