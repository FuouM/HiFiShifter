// Command wrappers split out of the `commands.rs` facade; logic stays in
// commands/pitch_progress.rs.
use super::*;
use crate::state::AppState;
use tauri::State;

command! {
    pub fn get_clip_pitch_data(state: State<'_, AppState>, clip_ids: Vec<String>) -> serde_json::Value {
        pitch_progress::get_clip_pitch_data(state, clip_ids)
    }
}

command! {
    pub fn get_pitch_analysis_progress(
        state: State<'_, AppState>,
    ) -> Result<Option<hifishifter_kernel::pitch_analysis::PitchProgressPayload>, String> {
        pitch_progress::get_pitch_analysis_progress(state)
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_syllable_analysis_progress(
) -> Option<hifishifter_kernel::pitch_analysis::SyllableAnalysisProgress> {
    common::guard_command("get_syllable_analysis_progress", None, || {
        pitch_progress::get_syllable_analysis_progress()
    })
}
