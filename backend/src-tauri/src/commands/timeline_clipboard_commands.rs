// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/timeline_clipboard.rs.
use super::*;
use crate::state::AppState;
use tauri::State;

#[tauri::command(rename_all = "camelCase")]
pub fn copy_timeline_clips(state: State<'_, AppState>, clip_ids: Vec<String>) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "copy_timeline_clips",
            serde_json::json!({ "ok": false, "error": "panic in command: copy_timeline_clips" }),
            || timeline_clipboard::copy_timeline_clips(&state, clip_ids),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn copy_timeline_tracks(
    state: State<'_, AppState>,
    track_ids: Vec<String>,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "copy_timeline_tracks",
            serde_json::json!({ "ok": false, "error": "panic in command: copy_timeline_tracks" }),
            || timeline_clipboard::copy_timeline_tracks(&state, track_ids),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn paste_timeline_clipboard(
    state: State<'_, AppState>,
    mode: Option<String>,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "paste_timeline_clipboard",
            serde_json::json!({ "ok": false, "error": "panic in command: paste_timeline_clipboard" }),
            || timeline_clipboard::paste_timeline_clipboard(&state, mode),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn has_timeline_clipboard() -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "has_timeline_clipboard",
            serde_json::json!({ "ok": false, "error": "panic in command: has_timeline_clipboard" }),
            timeline_clipboard::has_timeline_clipboard,
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn clipboard_kind() -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "clipboard_kind",
            serde_json::json!({ "ok": false, "error": "panic in command: clipboard_kind" }),
            timeline_clipboard::clipboard_kind,
        )
    }
}

// Generic clipboard commands live in commands/clipboard.rs; registration uses the full module
// path, like project_save_commands (see generate_handler! in lib.rs).
#[tauri::command(rename_all = "camelCase")]
pub fn set_timeline_tempo_map(
    state: State<'_, AppState>,
    tempo_map: Option<Vec<hifishifter_kernel::models::TempoPointPayload>>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_timeline_tempo_map",
            common::timeline_error_payload("panic in command: set_timeline_tempo_map"),
            || timeline::set_timeline_tempo_map(state, tempo_map),
        )
    }
}
