//! Thin Tauri adapter for the original parameter commands; curve / default / conversion logic
//! is shared with the plugin (no second copy).
use crate::state::{AppState, HistoryOp, TimelineState};
use hifishifter_kernel::editor::{params, ParamHost};
use tauri::State;

impl ParamHost for AppState {
    fn timeline(&self) -> &std::sync::Mutex<TimelineState> {
        &self.timeline
    }
    fn checkpoint_timeline(&self, timeline: &TimelineState, operation: HistoryOp) {
        AppState::checkpoint_timeline(self, timeline, operation);
    }
    fn mark_dirty(&self) {
        self.param_curve_revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.mark_project_dirty_and_retitle();
    }
    fn authority_revision(&self) -> u64 {
        self.param_curve_revision
            .load(std::sync::atomic::Ordering::Acquire)
    }
    fn publish_timeline(&self, timeline: TimelineState) {
        self.audio_engine.update_timeline(timeline);
    }
}

/// Read original/edited frames, keeping the existing binary, stride and sentinel formats.
pub(super) fn get_param_frames(
    state: State<'_, AppState>,
    track_id: String,
    param: String,
    start_frame: u32,
    frame_count: u32,
    stride: Option<u32>,
    binary: Option<bool>,
    with_sentinel: Option<bool>,
) -> hifishifter_kernel::models::ParamFramesPayload {
    params::get_param_frames(
        &*state,
        track_id,
        param,
        start_frame,
        frame_count,
        stride,
        binary,
        with_sentinel,
    )
}
/// Write parameters; checkpoint only controls undo, dirty side effects are recorded by the
/// shared logic.
pub(crate) fn set_param_frames(
    state: &AppState,
    track_id: String,
    param: String,
    start_frame: u32,
    values: Vec<f32>,
    checkpoint: Option<bool>,
    present: Option<Vec<bool>>,
) -> serde_json::Value {
    params::set_param_frames_with_present(
        state,
        track_id,
        param,
        start_frame,
        values,
        present,
        checkpoint,
    )
}
/// Restore original parameters without changing the original chunk checkpoint contract.
pub(crate) fn restore_param_frames(
    state: &AppState,
    track_id: String,
    param: String,
    start_frame: u32,
    frame_count: u32,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    params::restore_param_frames(state, track_id, param, start_frame, frame_count, checkpoint)
}
/// Volume/dynamics conversion keeps using the original authoritative baseline compensation.
pub(super) fn convert_mix_param(
    state: State<'_, AppState>,
    track_id: String,
    from: String,
    ranges: Vec<crate::commands::ConvertRange>,
) -> serde_json::Value {
    params::convert_mix_param(&*state, track_id, from, ranges)
}
/// Read static parameters and defaults.
pub(super) fn get_static_param(
    state: State<'_, AppState>,
    track_id: String,
    param: String,
) -> hifishifter_kernel::models::StaticParamValuePayload {
    params::get_static_param(&*state, track_id, param)
}
/// Write static parameters; standalone device updates keep the existing path.
pub(crate) fn set_static_param(
    state: &AppState,
    track_id: String,
    param: String,
    value: f64,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    params::set_static_param(state, track_id, param, value, checkpoint)
}
/// Shared time-domain mapping of the original parameters; whether the plugin allows geometry
/// operations is gated by the plugin command admission.
pub(crate) fn stretch_track_linked_params(
    state: &AppState,
    track_id: String,
    mappings: Vec<crate::state::StretchLinkedRangeSec>,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    params::stretch_track_linked_params(state, track_id, mappings, checkpoint)
}
