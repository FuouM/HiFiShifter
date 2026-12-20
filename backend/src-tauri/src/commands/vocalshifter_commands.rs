// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/vocalshifter.rs.
use super::*;
use crate::state::AppState;
use tauri::{State, Window};

#[tauri::command(rename_all = "camelCase")]
pub async fn open_vocalshifter_dialog(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        common::guard_command(
            "open_vocalshifter_dialog",
            serde_json::json!({ "ok": false, "error": "panic in command: open_vocalshifter_dialog" }),
            || vocalshifter::open_vocalshifter_dialog(&app),
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("open_vocalshifter_dialog task failed: {error}") })
    })
}

command! {
    pub fn import_vocalshifter_project(
        state: State<'_, AppState>,
        window: Window,
        vsp_path: String,
    ) -> serde_json::Value {
        vocalshifter::import_vocalshifter_project(state.inner(), &window, vsp_path)
    }
}

command! {
    /// Pastes the VocalShifter clipboard. The parameter editor's multi-selection arrives as
    /// `selectionRanges` (startFrame/frameCount per range): data aligns to the START of the first
    /// range and only frames inside some range are written; gaps keep their values. The old
    /// single-window parameters remain for compatibility (equivalent to one range).
    pub fn paste_vocalshifter_clipboard(
        state: State<'_, AppState>,
        selection_ranges: Option<Vec<param_selection_window::SelectionFrameRange>>,
        selection_start_frame: Option<usize>,
        selection_max_frames: Option<usize>,
        active_param: Option<String>,
    ) -> serde_json::Value {
        vocalshifter_clipboard::paste_vocalshifter_clipboard(
            state.inner(),
            selection_ranges,
            selection_start_frame,
            selection_max_frames,
            active_param,
        )
    }
}
