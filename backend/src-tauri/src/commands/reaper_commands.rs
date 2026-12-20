// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/reaper.rs.
use super::*;
use crate::state::AppState;
use tauri::{State, Window};

#[tauri::command(rename_all = "camelCase")]
pub async fn open_reaper_dialog(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        common::guard_command(
            "open_reaper_dialog",
            serde_json::json!({ "ok": false, "error": "panic in command: open_reaper_dialog" }),
            || reaper::open_reaper_dialog(&app),
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("open_reaper_dialog task failed: {error}") })
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn import_reaper_project(
    state: State<'_, AppState>,
    window: Window,
    rpp_path: String,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "import_reaper_project",
            serde_json::json!({ "ok": false, "error": "panic in command: import_reaper_project" }),
            || reaper::import_reaper_project(state.inner(), &window, rpp_path),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn paste_reaper_clipboard(
    state: State<'_, AppState>,
    selection_start_frame: Option<usize>,
    selection_max_frames: Option<usize>,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "paste_reaper_clipboard",
            serde_json::json!({ "ok": false, "error": "panic in command: paste_reaper_clipboard" }),
            || {
                reaper_clipboard::paste_reaper_clipboard(
                    state.inner(),
                    selection_start_frame,
                    selection_max_frames,
                )
            },
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn has_reaper_clipboard() -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "has_reaper_clipboard",
            serde_json::json!({ "ok": false, "error": "panic in command: has_reaper_clipboard" }),
            || {
                serde_json::json!({
                    "ok": true,
                    "available": reaper_clipboard::has_reaper_clipboard(),
                })
            },
        )
    }
}
