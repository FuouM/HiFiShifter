// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/syllable.rs.
use super::*;
use crate::state::AppState;
use tauri::{Manager, State};

#[tauri::command(rename_all = "camelCase")]
pub fn get_param_block_view(
    state: State<'_, AppState>,
    root_track_id: String,
) -> Result<serde_json::Value, String> {
    common::guard_command(
        "get_param_block_view",
        Err("panic in get_param_block_view".into()),
        || param_blocks::get(&state, &root_track_id),
    )
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_param_block_edits(
    state: State<'_, AppState>,
    root_track_id: String,
    expected_edit_revision: u64,
    edits: Vec<hifishifter_kernel::param_blocks::UserParamBlock>,
    checkpoint: Option<bool>,
    curve_patches: Option<Vec<hifishifter_kernel::param_blocks::ParamBlockCurvePatch>>,
    expected_curve_revision: Option<u64>,
    expected_geometry_signature: Option<String>,
) -> Result<serde_json::Value, String> {
    common::guard_command(
        "set_param_block_edits",
        Err("panic in set_param_block_edits".into()),
        || {
            param_blocks::set(
                &state,
                root_track_id,
                expected_edit_revision,
                edits,
                checkpoint.unwrap_or(true),
                curve_patches.unwrap_or_default(),
                expected_curve_revision,
                expected_geometry_signature,
            )
        },
    )
}

#[tauri::command(rename_all = "camelCase")]
pub fn restore_game_param_blocks(
    state: State<'_, AppState>,
    root_track_id: String,
    ranges: Vec<hifishifter_kernel::editor::SelectionFrameRange>,
    checkpoint: Option<bool>,
) -> Result<serde_json::Value, String> {
    common::guard_command(
        "restore_game_param_blocks",
        Err("panic in restore_game_param_blocks".into()),
        || param_blocks::restore_game(&state, root_track_id, ranges, checkpoint.unwrap_or(true)),
    )
}

/// Cancels an in-flight syllable analysis (called by the frontend when the layer closes or the
/// root track switches). Tauri needs it too: the frontend `timeline.ts` sends
/// `cancel_clip_syllable_analysis` on every host, and the standalone app lacked it.
#[tauri::command(rename_all = "camelCase")]
pub fn cancel_clip_syllable_analysis() -> serde_json::Value {
    hifishifter_kernel::pitch_analysis::cancel_syllable_analysis();
    serde_json::json!({"ok": true})
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_clip_syllable_spans(
    state: State<'_, AppState>,
    clip_id: String,
) -> Result<syllable::ClipSyllableAnalysisPayload, String> {
    common::guard_command(
        "get_clip_syllable_spans",
        Err("panic in command: get_clip_syllable_spans".to_string()),
        || syllable::get_clip_syllable_spans(state, clip_id),
    )
}

#[tauri::command(rename_all = "camelCase")]
pub async fn analyze_clip_syllables(
    app: tauri::AppHandle,
    clip_id: Option<String>,
    clip_ids: Option<Vec<String>>,
) -> Result<serde_json::Value, String> {
    let batched = clip_ids.is_some();
    let ids = clip_ids.unwrap_or_else(|| clip_id.into_iter().collect());
    if ids.is_empty() || ids.len() > 512 {
        return Err("clipId or clipIds (1..=512) required".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        if batched {
            let results = syllable::analyze_clip_syllables_batch(state, ids)?;
            Ok(serde_json::json!({"results": results}))
        } else {
            let reply = syllable::analyze_clip_syllables(state, ids.into_iter().next().unwrap())?;
            serde_json::to_value(reply).map_err(|error| error.to_string())
        }
    })
    .await
    .map_err(|e| format!("syllable analysis worker failed: {e}"))?
}
