//! Audio block -> pitch-reference conversion: analyses the pitch curves, `state` writes them.

use crate::pitch_analysis::clip_analysis::compute_clip_pitch_midi;
use crate::state::TimelineState;
use std::collections::HashMap;

/// Converts audio blocks in `clip_ids` to pitch-reference blocks.
///
/// Runs pitch analysis (cache-backed): the caller decides under which locks.
pub fn convert_clips_to_pitch_reference(timeline: &mut TimelineState, clip_ids: &[String]) {
    let fp_ms = TimelineState::pitch_reference_frame_period_ms();
    let pitch_curves: HashMap<String, Vec<f32>> = timeline
        .pitch_reference_conversion_candidates(clip_ids)
        .into_iter()
        .filter_map(|clip| Some((clip.id.clone(), compute_clip_pitch_midi(clip, fp_ms)?)))
        .collect();
    timeline.convert_clips_to_pitch_reference(clip_ids, &pitch_curves);
}
