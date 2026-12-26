//! Root-track pitch job decisions (assembly gate, `build_pitch_job`).
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_analysis/analysis.md

use crate::state::{PitchAnalysisAlgo, TimelineState};

use super::{build_root_pitch_key, PitchJob};

/// Assembly gate: whether the root **may** have an assembly task (ignores "already up to date").
///
/// Invariant: the gate must cover the render gate (every cause of
/// `pitch_editing::does_clip_need_processor_render`); see the design notes page.
fn assembly_gate_open(tl: &TimelineState, root_track_id: &str) -> bool {
    // A missing track counts as the default config (compose off, default algo); do not use
    // `Unknown` as a sentinel, it has real execution semantics (`PitchAnalysisAlgo::effective`).
    let (compose_enabled, algo) = tl
        .tracks
        .iter()
        .find(|t| t.id == root_track_id)
        .map(|t| (t.compose_enabled, t.pitch_analysis_algo.clone()))
        .unwrap_or((false, PitchAnalysisAlgo::default()));

    if matches!(algo, PitchAnalysisAlgo::None) {
        return false;
    }

    // An unmuted pitch reference block (MIDI clip) triggers pitch_orig assembly even when
    // compose_enabled is false, so its data reaches pitch_edit and affects rendering.
    let has_active_midi_clip = tl.clips.iter().any(|c| {
        tl.resolve_root_track_id(&c.track_id).as_deref() == Some(root_track_id)
            && !c.muted
            && c.has_pitch_source()
    });
    if compose_enabled || has_active_midi_clip {
        return true;
    }

    // Fallback: every cause of the render gate (hand-drawn curves, active pitch edits, child
    // track formant offsets...) must wake analysis. Reusing the per-clip render-gate predicate
    // `does_clip_need_processor_render` yields "analysis gate ⊇ render gate".
    tl.clips.iter().any(|c| {
        tl.resolve_root_track_id(&c.track_id).as_deref() == Some(root_track_id)
            && crate::pitch_editing::does_clip_need_processor_render(tl, c, c.start_sec)
    })
}

/// Whether the root's original pitch line can still actually be produced.
///
/// Delegates to [`crate::pitch_analysis::clip_jobs::clip_pitch_analysis_can_be_produced`], the same predicate
/// the scheduler uses, so "waiting" and "will produce" cannot disagree.
pub fn pitch_analysis_can_run(tl: &TimelineState, root_track_id: &str) -> bool {
    let frame_period_ms = tl.frame_period_ms();
    tl.clips.iter().any(|clip| {
        tl.resolve_root_track_id(&clip.track_id).as_deref() == Some(root_track_id)
            && crate::pitch_analysis::clip_jobs::clip_pitch_analysis_can_be_produced(
                tl,
                clip,
                frame_period_ms,
            )
    })
}

/// Whether the root has an original line **pending assembly** (`pitch_orig_key` not set).
///
/// The render gate's "wait for analysis?" predicate: `false` means no assembly task, so the
/// caller must not mark rendering pending. Shares [`assembly_gate_open`] with
/// `build_pitch_job` and is ANDed with [`pitch_analysis_can_run`], so "waiting" implies
/// "will produce".
pub fn root_pitch_assembly_pending(tl: &TimelineState, root_track_id: &str) -> bool {
    // Cheapest check first (a map lookup); the other two iterate the root's clips. In steady
    // state (line already assembled) this short-circuits.
    tl.params_by_root_track.get(root_track_id).is_some_and(|e| {
        // Stale is not "waiting": the curve is from the previous layout but still drawable and
        // renderable. Counting it as pending would stall the render gate on a pure geometry
        // change (see `OriginalPitchState`).
        e.pitch_orig_key.is_none()
    }) && assembly_gate_open(tl, root_track_id)
        && pitch_analysis_can_run(tl, root_track_id)
}

/// Decide whether a root track needs (re)assembly of `pitch_orig`; returns the cache key.
///
/// `None` means nothing to do, when either holds:
/// - [`assembly_gate_open`] is false (Compose off, no unmuted pitch reference block, no active
///   pitch edit; or the algorithm is `PitchAnalysisAlgo::None`);
/// - the existing `pitch_orig` key and length are already current.
pub fn build_pitch_job(tl: &TimelineState, root_track_id: &str) -> Option<PitchJob> {
    if !assembly_gate_open(tl, root_track_id) {
        return None;
    }
    let fp = tl.frame_period_ms();
    let target = tl.curve_window_frames_for_root(root_track_id, fp);

    let key = build_root_pitch_key(tl, root_track_id);
    let layout_key = super::build_root_pitch_layout_key(tl, root_track_id);

    // Up to date: do nothing. Content key and layout key must both match: the former avoids
    // re-running analysis, the latter reassembles from the same content cache after
    // move/split/trim.
    let is_up_to_date = tl
        .params_by_root_track
        .get(root_track_id)
        .map(|e| {
            e.pitch_orig_key.as_deref() == Some(&key)
                && e.pitch_layout_key.as_deref() == Some(&layout_key)
                && e.pitch_orig.len() == target
        })
        .unwrap_or(false);
    if is_up_to_date {
        return None;
    }

    Some(PitchJob {
        root_track_id: root_track_id.to_string(),
        key,
    })
}

#[cfg(test)]
mod tests;
