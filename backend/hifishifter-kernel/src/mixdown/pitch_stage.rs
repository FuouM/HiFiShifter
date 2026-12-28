//! Pitch-edit stage of the mix loop: whole-clip render-cache reuse/backfill, host or file pitch
//! edit, and the breath-stem mix-in.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown/pitch_stage.md

use super::gain::sample_automation_curve_at_sec;
use super::host_pcm::apply_host_pitch_edit;
use super::pitch_report::PitchEditApplicationReport;
use super::plan::ActivePlan;
use super::segment::{SegmentBuf, SegmentTiming};
use super::{MixContext, MixCounters};
use crate::pitch_editing::PitchEditApplication;
use crate::state::TimelineState;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Switch for export reusing the whole-clip render cache (default on).
/// `HIFISHIFTER_EXPORT_RENDER_CACHE=0|false|off|no` turns it off (quick rollback and sample-exact
/// A/B checks; see the reuse gate in [`apply_pitch_stage`]). The cache's own switch
/// (`RenderCacheSettings.enabled`) is checked in `render_cache`; when off, reads/writes degrade
/// to misses.
fn export_render_cache_reuse_enabled() -> bool {
    match crate::env_config::export_render_cache() {
        // The environment variable wins, for quick A/B and rollback without changing settings.
        Some(enabled) => enabled,
        // Without the variable, follow the setting of the render-cache manager window (default on).
        None => crate::render_cache::export_reuse_enabled(),
    }
}

/// Whole-clip render cache key for export (same measure as preview/playback, see
/// [`crate::render_key`]). `None` = the clip takes no part in processor rendering (muted / no
/// source / no pitch edit needed), so there is no cache entry.
pub(super) fn export_clip_render_cache_key(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
    sr: u32,
    scale_signature: &str,
) -> Option<crate::synth_clip_cache::RenderedClipCacheKey> {
    let input =
        crate::render_key::rendered_hash_input_for_clip(timeline, clip, sr, scale_signature)?;
    Some(crate::synth_clip_cache::RenderedClipCacheKey {
        clip_id: clip.id.clone(),
        param_hash: crate::synth_clip_cache::compute_rendered_clip_hash(&input),
    })
}

/// Runs the pitch-edit stage on one clip segment and returns the (possibly replaced) buffer.
pub(super) fn apply_pitch_stage(
    ctx: &MixContext<'_>,
    plan: &ActivePlan<'_>,
    in_channels: u16,
    host_hashes: &HashMap<&str, blake3::Hash>,
    counters: &mut MixCounters,
    pitch_report: &mut PitchEditApplicationReport,
    timing: &SegmentTiming,
    mut segment: SegmentBuf,
) -> Result<SegmentBuf, String> {
    let timeline = ctx.timeline;
    let opts = ctx.opts;
    let sources = ctx.sources;
    let out_rate = ctx.out_rate;
    let clip = plan.clip;
    let source_path = plan.source_path;
    let clip_start_sec = plan.clip_start_sec;
    let clip_total_frames = plan.clip_total_frames;
    let playback_rate = plan.playback_rate;
    let pre_silence_sec = timing.pre_silence_sec;
    let loop_seg_local_start_sec = timing.loop_seg_local_start_sec;

    // -- pitch edit (may be short-circuited by the whole-clip render cache) --
    // Reuse is allowed only when the exported audio corresponds byte for byte to the cached
    // one (whole clip, from clip-local frame 0, incl. leading silence). All of these are
    // required: 1. `apply_pitch_edit`; 2. non-Loop; 3. no leading silence; 4. `playback_rate
    // == 1` (DSP replaces the buffer only when rate != 1, and equal length keeps downstream
    // geometry); 5. no tension (it is part of the render, cache entries may predate tension
    // edits); 6. `segment` length == clip local frames. Breath may reuse: the cached main PCM
    // is the harmonic part and breath an independent stem mixed per breath_gain (see
    // `audio_engine::mix::sample_clip_pcm`), valid because `chain(gain) = chain(0) + noise *
    // gain`. Export never backfills breath entries (see `store_ok` below; docs page).
    let clip_breath_active = crate::pitch_editing::clip_breath_active(timeline, clip);
    let clip_tension_active = timeline
        .resolve_root_track_id(&clip.track_id)
        .and_then(|root| timeline.params_by_root_track.get(&root))
        .map(|entry| {
            crate::pitch_editing::hifigan_tension_active_for_clip(entry, clip, clip_start_sec)
        })
        .unwrap_or(false);
    let clip_growl_active = timeline
        .resolve_root_track_id(&clip.track_id)
        .and_then(|root| timeline.params_by_root_track.get(&root))
        .map(|entry| {
            crate::pitch_editing::hifigan_growl_active_for_clip(entry, clip, clip_start_sec)
        })
        .unwrap_or(false);
    let reuse_key = if sources.is_none()
        && export_render_cache_reuse_enabled()
        && opts.apply_pitch_edit
        && !clip.loop_enabled
        && pre_silence_sec <= 1e-6
        && (playback_rate - 1.0).abs() <= 1e-6
        && !clip_tension_active
        && !clip_growl_active
        && segment.len() == clip_total_frames * 2
    {
        export_clip_render_cache_key(timeline, clip, out_rate, ctx.scale_signature.as_str())
    } else {
        None
    };
    // Breath-layer gain curve and frame period: same as the snapshot's
    // `EngineClip.breath_curve` (root track `extra_curves["breath_gain"]`, default gain 1.0).
    let breath_gain_curve: Option<&[f32]> = if clip_breath_active {
        timeline
            .resolve_root_track_id(&clip.track_id)
            .and_then(|root| timeline.params_by_root_track.get(&root))
            .and_then(|entry| entry.extra_curves.get("breath_gain"))
            .map(|curve| curve.as_slice())
    } else {
        None
    };
    let breath_frame_period_ms = timeline
        .resolve_root_track_id(&clip.track_id)
        .and_then(|root| timeline.params_by_root_track.get(&root))
        .map(|entry| entry.frame_period_ms.max(0.1))
        .unwrap_or(5.0);

    if opts.apply_pitch_edit {
        let seg_start_sec = clip_start_sec + pre_silence_sec + loop_seg_local_start_sec;
        let mut seg = segment.into_owned();
        let mut used_cache = false;

        // Hit: use the whole-clip render result, skipping decode/resample/stretch/pitch-edit
        // DSP.
        let mut breath_stem: Option<Arc<Vec<f32>>> = None;
        if let Some(key) = reuse_key.as_ref() {
            if let Some(entry) = crate::render_cache::load_rendered(key, out_rate) {
                // Re-check the length: equal length keeps downstream geometry. A breath entry
                // also needs the stem to match the main PCM length (or the mix-in misaligns).
                let stem_ok = entry
                    .breath_noise_stereo
                    .as_ref()
                    .map(|stem| stem.len() == entry.pcm_stereo.len())
                    .unwrap_or(true);
                // A breath clip needs a stem: an entry without one means the preview render did
                // not separate (HNSEP failed and degraded); using it would drop the breath
                // layer.
                let breath_ok = !clip_breath_active || entry.breath_noise_stereo.is_some();
                if entry.pcm_stereo.len() == seg.len() && stem_ok && breath_ok {
                    seg = entry.pcm_stereo.as_ref().clone();
                    breath_stem = entry.breath_noise_stereo.clone();
                    used_cache = true;
                    counters.cache_reused = counters.cache_reused.saturating_add(1);
                    if let Some(stats) = opts.cache_stats.as_ref() {
                        stats.reused.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }

        let outcome = if used_cache {
            PitchEditApplication::Applied
        } else if sources.is_some() {
            let applied = apply_host_pitch_edit(
                timeline,
                clip,
                seg_start_sec,
                out_rate,
                in_channels,
                host_hashes[source_path.as_str()],
                &mut seg,
                opts.cancel_flag.as_deref(),
            )?;
            if applied {
                PitchEditApplication::Applied
            } else {
                PitchEditApplication::NotNeeded
            }
        } else {
            crate::pitch_editing::maybe_apply_pitch_edit_to_clip_segment(
                timeline,
                clip,
                clip_start_sec,
                seg_start_sec,
                out_rate,
                &mut seg,
            )
            .unwrap_or_else(|e| {
                // A processor failure is reported in the application result, so the raw audio
                // left in `seg` never counts as rendered output (nor is it backfilled below).
                //
                // Rate-limit: this path runs per clip and one bad source can fail every
                // segment; per-line ERRORs would drown the unique "this synthesis failed"
                // signal.
                crate::log_limiter::emit_limited_key(
                    log::Level::Error,
                    "mixdown.pitch-edit-failed",
                    format_args!("[pitch_edit] clip_id={} ERROR: {e}", clip.id),
                );
                PitchEditApplication::Unavailable {
                    reason: format!("pitch_processor_error: {e}"),
                }
            })
        };
        pitch_report.record(&clip.id, &outcome);
        let rendered_ok = matches!(
            outcome,
            PitchEditApplication::Applied | PitchEditApplication::NotNeeded
        );
        segment = SegmentBuf::Owned(seg);

        // Breath-layer mix-in, only when the cache was used (on a miss the chain already mixed
        // by breath_gain). Same formula as playback: `out = harmonic + stem * breath_gain(abs
        // time)`, with the playback frame basis (`round(clip.start_sec * sr) + clip-local
        // frame`) to avoid sub-sample disagreement at curve sampling edges.
        if let Some(stem) = breath_stem.as_ref() {
            let clip_start_frame = (clip_start_sec * out_rate as f64).round() as u64;
            let seg_slice = segment.as_mut();
            for frame in 0..(seg_slice.len() / 2) {
                let idx = frame * 2;
                if idx + 1 >= stem.len() {
                    break;
                }
                let abs_sec = (clip_start_frame + frame as u64) as f64 / out_rate as f64;
                let gain = sample_automation_curve_at_sec(
                    breath_gain_curve,
                    abs_sec,
                    breath_frame_period_ms,
                    1.0,
                );
                seg_slice[idx] += stem[idx] * gain;
                seg_slice[idx + 1] += stem[idx + 1] * gain;
            }
        }

        // Backfill only when this render succeeded and produced the cache-contract shape: on
        // failure `seg` is still unprocessed source audio (what `render_single_clip` refuses to
        // cache), and a breath clip miss yields an in-chain mixed result unlike the cached
        // "harmonic + stem", which would poison playback (export is read-only for breath).
        let store_ok = rendered_ok && !clip_breath_active;
        if store_ok {
            if let Some(key) = reuse_key.as_ref() {
                crate::render_cache::store_rendered(
                    key,
                    &crate::synth_clip_cache::RenderedClipCacheEntry {
                        pcm_stereo: segment.to_shared(),
                        breath_noise_stereo: None,
                        frames: (segment.len() / 2) as u64,
                        sample_rate: out_rate,
                        rendered_take_id: clip.active_take_id.clone(),
                    },
                );
                counters.cache_stored = counters.cache_stored.saturating_add(1);
                if let Some(stats) = opts.cache_stats.as_ref() {
                    stats.stored.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
    Ok(segment)
}
