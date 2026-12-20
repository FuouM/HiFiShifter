// Command wrappers split out of the `commands.rs` facade; logic stays in
// commands/pitch_progress.rs.
use super::*;
use crate::state::AppState;
use tauri::State;

#[tauri::command(rename_all = "camelCase")]
pub fn get_clip_pitch_data(state: State<'_, AppState>, clip_ids: Vec<String>) -> serde_json::Value {
    {
        common::guard_command(
            "get_clip_pitch_data",
            serde_json::json!({ "ok": false, "error": "panic in command: get_clip_pitch_data" }),
            || pitch_progress::get_clip_pitch_data(state, clip_ids),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_pitch_analysis_progress(
    state: State<'_, AppState>,
) -> Result<Option<hifishifter_kernel::pitch_analysis::PitchProgressPayload>, String> {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "get_pitch_analysis_progress",
            Err("panic in command: get_pitch_analysis_progress".to_string()),
            || pitch_progress::get_pitch_analysis_progress(state),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_syllable_analysis_progress(
) -> Option<hifishifter_kernel::pitch_analysis::SyllableAnalysisProgress> {
    common::guard_command("get_syllable_analysis_progress", None, || {
        pitch_progress::get_syllable_analysis_progress()
    })
}
