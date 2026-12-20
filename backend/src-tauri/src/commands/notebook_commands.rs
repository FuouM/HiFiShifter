// Command wrappers split out of the `commands.rs` facade; logic stays in commands/notebook.rs.
use super::*;
use crate::state::AppState;
use tauri::{Manager, State};

/// Store a notebook attachment (bytes of an image or clipboard payload).
#[tauri::command(rename_all = "camelCase")]
pub fn notebook_put_asset(
    state: State<'_, AppState>,
    asset_id: String,
    kind: String,
    ext: String,
    mime: Option<String>,
    data_base64: String,
    meta: Option<serde_json::Value>,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "notebook_put_asset",
            serde_json::json!({ "ok": false, "error": "panic in command: notebook_put_asset" }),
            || notebook::put_asset(state, asset_id, kind, ext, mime, data_base64, meta),
        )
    }
}

/// Read back an attachment's bytes (used for image rendering).
#[tauri::command(rename_all = "camelCase")]
pub fn notebook_read_asset(state: State<'_, AppState>, asset_id: String) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "notebook_read_asset",
            serde_json::json!({ "ok": false, "error": "panic in command: notebook_read_asset" }),
            || notebook::read_asset(state, asset_id),
        )
    }
}

/// List all attachments (for the attachment manager).
#[tauri::command(rename_all = "camelCase")]
pub fn notebook_list_assets(state: State<'_, AppState>) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "notebook_list_assets",
            serde_json::json!({ "ok": false, "error": "panic in command: notebook_list_assets" }),
            || notebook::list_assets(state),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn notebook_remove_asset(state: State<'_, AppState>, asset_id: String) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "notebook_remove_asset",
            serde_json::json!({ "ok": false, "error": "panic in command: notebook_remove_asset" }),
            || notebook::remove_asset(state, asset_id),
        )
    }
}

/// Remove orphan attachments by body references (called before saving).
#[tauri::command(rename_all = "camelCase")]
pub fn notebook_prune_assets(state: State<'_, AppState>) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "notebook_prune_assets",
            serde_json::json!({ "ok": false, "error": "panic in command: notebook_prune_assets" }),
            || notebook::prune_assets(state),
        )
    }
}

/// Read an image file as base64 (dropped images).
#[tauri::command(rename_all = "camelCase")]
pub async fn notebook_read_file_base64(path: String, max_bytes: Option<u64>) -> serde_json::Value {
    // File read plus base64 encoding can reach tens of MB: run on the blocking pool so a sync
    // command does not freeze the frontend (same pattern as import_audio_item).
    tauri::async_runtime::spawn_blocking(move || notebook::read_file_base64(path, max_bytes))
        .await
        .unwrap_or_else(|error| {
            serde_json::json!({
                "ok": false,
                "error": format!("notebook_read_task_failed: {error}")
            })
        })
}

/// Read the HiFiShifter payload (timeline clips / parameter lines) from the system clipboard
/// for staging.
#[tauri::command(rename_all = "camelCase")]
pub fn notebook_read_clipboard_payload() -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "notebook_read_clipboard_payload",
            serde_json::json!({ "ok": false, "error": "panic in command: notebook_read_clipboard_payload" }),
            notebook::read_clipboard_payload,
        )
    }
}

/// Write the staged payload bytes back to the system clipboard unchanged.
#[tauri::command(rename_all = "camelCase")]
pub fn notebook_write_clipboard_payload(
    payload_base64: String,
    text_summary: Option<String>,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "notebook_write_clipboard_payload",
            serde_json::json!({ "ok": false, "error": "panic in command: notebook_write_clipboard_payload" }),
            || notebook::write_clipboard_payload(payload_base64, text_summary),
        )
    }
}

/// Read the bitmap from the system clipboard (fallback path for pasted screenshots).
#[tauri::command(rename_all = "camelCase")]
pub fn notebook_read_clipboard_image() -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "notebook_read_clipboard_image",
            serde_json::json!({ "ok": false, "error": "panic in command: notebook_read_clipboard_image" }),
            notebook::read_clipboard_image,
        )
    }
}

/// Close the notebook edit's undo-merge window (on mode switch / blur / panel close / before
/// saving).
#[tauri::command(rename_all = "camelCase")]
pub fn seal_project_notes_history(state: State<'_, AppState>) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "seal_project_notes_history",
            serde_json::json!({ "ok": false, "error": "panic in command: seal_project_notes_history" }),
            || notebook::seal_notes_history(state),
        )
    }
}

/// Export the notebook body (.md / .html): images are embedded as data URIs (self-contained).
#[tauri::command(rename_all = "camelCase")]
pub async fn notebook_export_document(
    app: tauri::AppHandle,
    suggested_name: String,
    extension: String,
    content: String,
) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        common::guard_command(
            "notebook_export_document",
            serde_json::json!({ "ok": false, "error": "panic in command: notebook_export_document" }),
            || notebook::export_document(&app, state, suggested_name, extension, content),
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("notebook_export_document task failed: {error}") })
    })
}

/// Save an attachment as a standalone file.
#[tauri::command(rename_all = "camelCase")]
pub async fn notebook_save_asset_as(
    app: tauri::AppHandle,
    asset_id: String,
    suggested_name: Option<String>,
) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        common::guard_command(
            "notebook_save_asset_as",
            serde_json::json!({ "ok": false, "error": "panic in command: notebook_save_asset_as" }),
            || notebook::save_asset_as(&app, state, asset_id, suggested_name),
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("notebook_save_asset_as task failed: {error}") })
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_auto_backup_settings(
    state: State<'_, AppState>,
) -> hifishifter_kernel::config::AutoBackupSettings {
    common::guarded("get_auto_backup_settings", || {
        project::get_auto_backup_settings(state)
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn save_auto_backup_settings(
    state: State<'_, AppState>,
    settings: hifishifter_kernel::config::AutoBackupSettings,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "save_auto_backup_settings",
            serde_json::json!({ "ok": false, "error": "panic in command: save_auto_backup_settings" }),
            || project::save_auto_backup_settings(state, settings),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn run_timed_auto_backup(
    app: tauri::AppHandle,
    path_template: String,
) -> serde_json::Value {
    // Must be async + blocking pool: the periodic auto-backup deep-copies the whole
    // TimelineState, serializes it fully (msgpack/JSON) and fsyncs; inline on the IPC thread it
    // would stall the window and all IPC on every tick. Same convention as save_project; a task
    // panic becomes JoinError via spawn_blocking.
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        project::run_timed_auto_backup(state, path_template)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => serde_json::json!({
            "ok": false,
            "error": format!("Failed to join auto backup task: {error}"),
        }),
    }
}
