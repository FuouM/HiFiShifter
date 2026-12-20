use crate::state::AppState;
use hifishifter_kernel::pitch_analysis::PitchProgressPayload;
use hifishifter_kernel::sync::{MutexExt, RwLockExt};

/// Get current pitch analysis progress (Task 3.6)
pub(super) fn get_pitch_analysis_progress(
    state: tauri::State<AppState>,
) -> Result<Option<PitchProgressPayload>, String> {
    // Prefer the pitch_analysis batch progress (includes the clip name).
    if let Some(batch) =
        hifishifter_kernel::pitch_analysis::batch_progress::get_clip_pitch_batch_progress()
    {
        return Ok(Some(PitchProgressPayload {
            root_track_id: String::new(),
            progress: batch.progress,
            eta_seconds: None,
            current_clip_name: batch.current_clip_name,
            completed_clips: batch.completed_clips,
            total_clips: batch.total_clips,
        }));
    }

    // Fall back to the legacy pitch_analysis_progress (single-clip path). Poison recovery
    // follows the repo-wide policy (a panic must not make this polling command fail forever).
    let progress = state.pitch_analysis_progress.read_or_recover();

    Ok(progress.as_ref().map(PitchProgressPayload::from))
}

/// Independent progress of note segmentation (GAME / VAD); polled only while the parameter
/// block tool/display is on.
pub(super) fn get_syllable_analysis_progress(
) -> Option<hifishifter_kernel::pitch_analysis::SyllableAnalysisProgress> {
    hifishifter_kernel::pitch_analysis::syllable_analysis_progress()
}

/// Read per-clip source pitch curves on demand (lazy loading for satellite windows).
///
/// The main window gets curves via the clip_pitch_data event; a satellite window opened later
/// missed it and snapshots omit large arrays, so it asks here once.
pub(super) fn get_clip_pitch_data(
    state: tauri::State<'_, AppState>,
    clip_ids: Vec<String>,
) -> serde_json::Value {
    // Poison recovery follows the repo-wide policy (see export_pitch_to_midi in commands.rs).
    let timeline = state.timeline.lock_or_recover();
    let mut payloads = Vec::new();
    for clip_id in clip_ids {
        let Some(clip) = timeline.clips.iter().find(|clip| clip.id == clip_id) else {
            continue;
        };
        if let Some(payload) = crate::audio_engine::build_clip_pitch_data_payload(&timeline, clip) {
            payloads.push(payload);
        }
    }
    serde_json::json!({ "ok": true, "payloads": payloads })
}
