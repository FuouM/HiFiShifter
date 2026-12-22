//! The single place where whole-clip render keys are built.
//!
//! Design notes: docs/backend/hifishifter-kernel/render_key.md

use crate::state::{Clip, TimelineState, Track, TrackParamsState};
use crate::synth_clip_cache::RenderedClipHashInput;

/// Clip playback rate (invalid values count as 1.0, matching the realtime engine).
pub fn clip_playback_rate(clip: &Clip) -> f64 {
    let rate = clip.playback_rate as f64;
    if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        1.0
    }
}

/// Render material of a clip: the root track's parameters and the track itself.
pub struct ClipRenderMaterial<'a> {
    pub entry: &'a TrackParamsState,
    pub track: &'a Track,
}

/// Resolves a clip's render material and answers "does this clip need rendering now".
///
/// This is the only implementation of that decision: pending-render collection (hot path) and
/// miss-attribution diagnostics must both use it, or written and queried keys drift apart.
///
/// `find_track` is injected: the hot path passes a prebuilt O(1) lookup, diagnostics a linear
/// search (at most once per miss; track count is small).
pub fn resolve_render_material<'a>(
    timeline: &'a TimelineState,
    clip: &Clip,
    find_track: impl Fn(&str) -> Option<&'a Track>,
) -> Option<ClipRenderMaterial<'a>> {
    if clip.muted || clip.source_path.is_none() {
        return None;
    }
    // Check whether the clip needs pitch editing
    let clip_start_sec = clip.start_sec.max(0.0);
    if !crate::pitch_editing::does_clip_need_processor_render(timeline, clip, clip_start_sec) {
        return None;
    }
    // Fetch the pitch-edit parameters (per root track)
    let clip_root = timeline.resolve_root_track_id(&clip.track_id)?;
    let entry = timeline.params_by_root_track.get(&clip_root)?;
    let track = find_track(&clip_root)?;
    Some(ClipRenderMaterial { entry, track })
}

/// Builds the whole-clip render hash input.
///
/// Every place that computes a render-cache key (pending collection, breath-noise key, snapshot
/// fallback, future export reuse) must go through this function so key inputs cannot drift.
pub fn build_rendered_hash_input<'a>(
    clip: &'a Clip,
    entry: &'a TrackParamsState,
    renderer_id: &'a str,
    sr: u32,
    input_pitch_curve: Option<&'a [f32]>,
    compose_enabled: bool,
    scale_signature: &'a str,
) -> RenderedClipHashInput<'a> {
    let start_frame = (clip.start_sec.max(0.0) * sr as f64).round() as u64;
    let end_frame = start_frame + (clip.length_sec.max(0.0) * sr as f64).round().max(1.0) as u64;

    RenderedClipHashInput {
        clip_id: &clip.id,
        source_path: clip.source_path.as_deref().unwrap_or(""),
        source_file_mtime: clip.source_file_mtime,
        source_file_fingerprint: clip.source_file_fingerprint,
        active_take_id: clip.active_take_id.as_deref(),
        renderer_id,
        start_frame,
        end_frame,
        sample_rate: sr,
        playback_rate: clip_playback_rate(clip),
        reversed: clip.reversed,
        loop_enabled: clip.loop_enabled,
        channel_mode: clip.channel_mode,
        source_range_q: (
            (clip.source_start_sec * 1000.0).round() as i64,
            (clip.source_end_sec * 1000.0).round() as i64,
        ),
        pitch_edit: entry.pitch_edit.as_slice(),
        pitch_orig: Some(entry.pitch_orig.as_slice()),
        frame_period_ms: entry.frame_period_ms.max(0.1),
        extra_curves: &entry.extra_curves,
        extra_params: &entry.extra_params,
        formant_morph: clip.formant_morph.as_ref().filter(|params| params.enabled),
        input_pitch_curve,
        compose_enabled,
        scale_signature,
        source_file_size: clip.source_file_size,
    }
}

/// Assembles the render-key input of one clip (same definition as collection and snapshot
/// fallback).
pub fn rendered_hash_input_for_clip<'a>(
    timeline: &'a TimelineState,
    clip: &'a Clip,
    sr: u32,
    scale_signature: &'a str,
) -> Option<RenderedClipHashInput<'a>> {
    let material = resolve_render_material(timeline, clip, |id| {
        timeline.tracks.iter().find(|t| t.id == id)
    })?;
    let kind =
        crate::state::SynthPipelineKind::from_track_algo(&material.track.pitch_analysis_algo);
    let renderer_id = crate::renderer::get_renderer(kind).id();
    Some(build_rendered_hash_input(
        clip,
        material.entry,
        renderer_id,
        sr,
        None,
        material.track.compose_enabled,
        scale_signature,
    ))
}

/// Shared lock that tests computing render keys must hold: tests that compute keys take the read
/// lock, the one test that rewrites the runtime stretch settings takes the write lock.
#[cfg(test)]
pub mod test_locks {
    use crate::sync::RwLockExt;
    use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

    static STRETCH_GLOBAL_LOCK: RwLock<()> = RwLock::new(());

    /// Read lock: concurrent, but excludes tests that are changing the global.
    pub fn lock_stretch_global_read() -> RwLockReadGuard<'static, ()> {
        STRETCH_GLOBAL_LOCK.read_or_recover()
    }

    /// Write lock: held only by tests that rewrite the runtime stretch settings.
    pub fn lock_stretch_global_write() -> RwLockWriteGuard<'static, ()> {
        STRETCH_GLOBAL_LOCK.write_or_recover()
    }
}

#[cfg(test)]
mod tests;
