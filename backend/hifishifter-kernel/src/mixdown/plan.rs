//! Per-clip plan: the single place deciding whether a clip takes part in the mix.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown/plan.md

use super::decode::decode_cache_key;
use crate::gain::GainScope;
use crate::state::Clip;
use std::collections::{HashMap, HashSet};

/// Render-wide inputs of the plan.
pub(super) struct PlanInputs<'a> {
    pub(super) track_gain: &'a HashMap<String, (f32, bool, bool)>,
    pub(super) audible_tracks: &'a HashSet<String>,
    pub(super) gain_scope: GainScope,
    pub(super) out_rate: u32,
    pub(super) start_sec: f64,
    pub(super) end_sec: f64,
}

/// Resolved per-clip parameters shared by the decode-refcount pre-pass and the main loop.
pub(super) struct ActivePlan<'a> {
    pub(super) index: usize,
    pub(super) clip: &'a Clip,
    pub(super) source_path: &'a String,
    /// Normalized decode-cache key of `source_path` (file entry only uses it).
    pub(super) decode_key: String,
    /// item x take x track gain; negative is a phase inversion, never zero here.
    pub(super) gain: f32,
    pub(super) clip_start_sec: f64,
    pub(super) clip_end_sec: f64,
    /// Local total frames of the clip (timeline length x output rate).
    pub(super) clip_total_frames: usize,
    /// Sanitized playback rate (finite and positive, else 1.0).
    pub(super) playback_rate: f64,
}

/// Outcome of planning one clip. The mix loop and the refcount pre-pass read the same value, so
/// "will this clip decode?" has one definition.
pub(super) enum ClipPlan<'a> {
    /// Muted, inaudible track or no source: not even counted as considered.
    Ignored,
    /// Considered but contributes nothing: zero gain, invalid length or outside the window.
    Inactive,
    Active(ActivePlan<'a>),
}

impl<'a> ClipPlan<'a> {
    pub(super) fn build(index: usize, clip: &'a Clip, inputs: &PlanInputs<'_>) -> Self {
        if clip.muted {
            return Self::Ignored;
        }
        if !inputs.audible_tracks.contains(&clip.track_id) {
            return Self::Ignored;
        }
        let Some(source_path) = clip.source_path.as_ref() else {
            return Self::Ignored;
        };

        let (track_gain_value, _tmuted, _solo_ok) = inputs
            .track_gain
            .get(&clip.track_id)
            .cloned()
            .unwrap_or((1.0, false, true));
        // item x take: AppOwned counts both layers; HostOwned stays dry (1.0). A negative gain
        // is a phase inversion, not silence: only skip a true 0.
        let gain = clip.render_gain(inputs.gain_scope) * track_gain_value;
        if gain == 0.0 {
            return Self::Inactive;
        }

        // Timeline placement.
        let clip_start_sec = clip.start_sec.max(0.0);
        let clip_timeline_len_sec = clip.length_sec.max(0.0);
        if !(clip_timeline_len_sec.is_finite() && clip_timeline_len_sec > 0.0) {
            return Self::Inactive;
        }
        let clip_end_sec = clip_start_sec + clip_timeline_len_sec;
        // Local total frames of the clip (timeline length x output rate): the fade/range
        // geometry and the cache reuse gate must use the same value.
        let clip_total_frames = (clip_timeline_len_sec * inputs.out_rate as f64)
            .round()
            .max(1.0) as usize;

        // Check overlap with requested render window.
        if clip_end_sec <= inputs.start_sec || clip_start_sec >= inputs.end_sec {
            return Self::Inactive;
        }

        let playback_rate = clip.playback_rate as f64;
        let playback_rate = if playback_rate.is_finite() && playback_rate > 0.0 {
            playback_rate
        } else {
            1.0
        };

        Self::Active(ActivePlan {
            index,
            clip,
            source_path,
            decode_key: decode_cache_key(source_path),
            gain,
            clip_start_sec,
            clip_end_sec,
            clip_total_frames,
            playback_rate,
        })
    }
}
