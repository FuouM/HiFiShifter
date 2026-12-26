//! Offline timeline mixdown: the file entry stays independent; the host entry only consumes
//! explicitly authorized PCM.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown.md

mod decode;
mod file_output;
mod gain;
mod host_pcm;
mod mix_clip;
mod options;
mod pitch_report;
mod pitch_stage;
mod plan;
mod progress;
mod resample;
mod segment;
mod source;

use crate::error_code::ErrorCode;
pub use file_output::{
    render_mixdown_to_file, render_mixdown_to_file_with_gain, render_mixdown_to_file_with_guard,
    render_mixdown_to_file_with_pcm,
};
pub use options::{MixdownCacheStats, MixdownOptions, MixdownResult, ProgressCallback};
pub use pitch_report::{MixdownRenderOutput, PitchEditApplicationReport, PitchEditUnprocessed};
pub use resample::{
    build_loop_tiled_segment, linear_resample_interleaved, reverse_interleaved_frames,
};
pub use source::{
    clip_duration_sec_from_wav, clip_loop_tile, clip_source_read, media_duration_sec, MixdownPcm,
    SourceIdentity, SourceRead,
};

use crate::state::TimelineState;
use decode::{load_clip_source, DecodeCache};
use gain::compute_track_gains;
use mix_clip::mix_clip;
use options::mixdown_cancelled;
use pitch_stage::apply_pitch_stage;
use plan::{ClipPlan, PlanInputs};
use progress::MixdownProgress;
use segment::{build_clip_segment, ClipSegment};
use std::collections::{HashMap, HashSet};

/// Render-wide inputs shared by every per-clip stage.
struct MixContext<'a> {
    timeline: &'a TimelineState,
    opts: &'a MixdownOptions,
    /// `Some` = host entry (PCM windows only); `None` = file entry (decodes from disk).
    sources: Option<&'a HashMap<String, MixdownPcm>>,
    out_rate: u32,
    start_sec: f64,
    end_sec: f64,
    out_frames: usize,
    debug: bool,
    /// Part of the render cache key: computed once per export (it walks the Tempo Map), same as
    /// in `collect_clips_needing_render`.
    scale_signature: String,
    /// Mix-phase progress (`0..1` mix ratio; mapping to overall progress is the caller's job).
    progress: &'a MixdownProgress<'a>,
}

/// Diagnostic clip counters of one render (summary log only).
#[derive(Default)]
struct MixCounters {
    considered: u32,
    decoded: u32,
    mixed: u32,
    /// Whole-clip render-cache reuse/backfill counters.
    cache_reused: u32,
    cache_stored: u32,
}

/// Renders from the real source files, keeping the standalone app's decode and file-domain
/// cache behavior.
pub fn render_mixdown_interleaved(
    timeline: &TimelineState,
    opts: MixdownOptions,
) -> Result<(u32, u16, f64, Vec<f32>), String> {
    let output = render_mixdown_internal(timeline, opts, None)?;
    Ok((
        output.sample_rate,
        output.channels,
        output.duration_sec,
        output.samples,
    ))
}

/// Detailed form of [`render_mixdown_interleaved`] carrying the truthful
/// pitch-edit application report. Preview paths use this before writing files.
pub fn render_mixdown_interleaved_detailed(
    timeline: &TimelineState,
    opts: MixdownOptions,
) -> Result<MixdownRenderOutput, String> {
    render_mixdown_internal(timeline, opts, None)
}

/// Renders from host PCM; a missing source, bad PCM or processor failure is an error, never a
/// file fallback.
pub fn render_mixdown_with_pcm(
    timeline: &TimelineState,
    opts: MixdownOptions,
    sources: &HashMap<String, MixdownPcm>,
) -> Result<(u32, u16, f64, Vec<f32>), String> {
    let output = render_mixdown_internal(timeline, opts, Some(sources))?;
    Ok((
        output.sample_rate,
        output.channels,
        output.duration_sec,
        output.samples,
    ))
}

fn render_mixdown_internal(
    timeline: &TimelineState,
    opts: MixdownOptions,
    sources: Option<&HashMap<String, MixdownPcm>>,
) -> Result<MixdownRenderOutput, String> {
    if mixdown_cancelled(&opts) {
        return Err(ErrorCode::ExportCancelled.code().to_string());
    }

    let debug = crate::log_policy::probes_enabled();

    let mut counters = MixCounters::default();
    let mut pitch_report = PitchEditApplicationReport::new(opts.apply_pitch_edit);

    let bpm = timeline.bpm;
    if !(bpm.is_finite() && bpm > 0.0) {
        return Err("invalid bpm".to_string());
    }

    let out_rate = opts.sample_rate.max(8000);
    let out_channels: u16 = 2;

    let project_sec = timeline.project_sec.max(0.0);
    let start_sec = opts.start_sec.max(0.0);
    let end_sec = opts.end_sec.unwrap_or(project_sec).max(start_sec);
    let duration_sec = (end_sec - start_sec).max(0.0);
    let out_frames = (duration_sec * out_rate as f64).round().max(1.0) as usize;
    let mut mix = vec![0.0f32; out_frames * out_channels as usize];

    let track_gain = compute_track_gains(&timeline.tracks, opts.gain_scope);

    // Precompute audible tracks set.
    let mut audible_tracks: HashSet<String> = HashSet::new();
    for (tid, (_gain, muted, solo_ok)) in &track_gain {
        if !*muted && *solo_ok {
            audible_tracks.insert(tid.clone());
        }
    }

    if !opts.apply_pitch_edit {
        let project_has_edits = timeline.clips.iter().any(|clip| {
            if clip.muted || !audible_tracks.contains(&clip.track_id) {
                return false;
            }
            let clip_start = clip.start_sec.max(0.0);
            let clip_end = clip_start + clip.length_sec.max(0.0);
            clip_end > start_sec
                && clip_start < end_sec
                && crate::pitch_editing::does_clip_need_processor_render(timeline, clip, clip_start)
        });
        pitch_report.mark_bypassed(project_has_edits);
    }

    let mix_progress = MixdownProgress::new(timeline.clips.len(), opts.progress.as_ref());
    let ctx = MixContext {
        timeline,
        opts: &opts,
        sources,
        out_rate,
        start_sec,
        end_sec,
        out_frames,
        debug,
        scale_signature: timeline.render_scale_signature(),
        progress: &mix_progress,
    };
    let mut host_hashes = HashMap::new();

    // One plan per clip, built once: the decode refcount below and the main loop read the same
    // value, so "does this clip decode?" cannot diverge between them.
    let plan_inputs = PlanInputs {
        track_gain: &track_gain,
        audible_tracks: &audible_tracks,
        gain_scope: opts.gain_scope,
        out_rate,
        start_sec,
        end_sec,
    };
    let plans: Vec<ClipPlan<'_>> = timeline
        .clips
        .iter()
        .enumerate()
        .map(|(index, clip)| ClipPlan::build(index, clip, &plan_inputs))
        .collect();
    let mut decode_cache = DecodeCache::new(&plans, sources.is_none());

    for (clip_index, plan) in plans.iter().enumerate() {
        // Report at the start of the iteration (= the first `clip_index` are done), before any
        // `continue`, so skipped clips do not drop a beat.
        mix_progress.begin_clip(clip_index);

        if mixdown_cancelled(&opts) {
            return Err(ErrorCode::ExportCancelled.code().to_string());
        }

        let active = match plan {
            ClipPlan::Ignored => continue,
            ClipPlan::Inactive => {
                counters.considered = counters.considered.saturating_add(1);
                continue;
            }
            ClipPlan::Active(active) => active,
        };
        counters.considered = counters.considered.saturating_add(1);

        let Some(source) = load_clip_source(&ctx, active, &mut decode_cache, &mut host_hashes)?
        else {
            continue;
        };
        counters.decoded = counters.decoded.saturating_add(1);

        let Some(ClipSegment { buf, timing }) = build_clip_segment(&ctx, active, &source)? else {
            continue;
        };
        let segment = apply_pitch_stage(
            &ctx,
            active,
            source.channels as u16,
            &host_hashes,
            &mut counters,
            &mut pitch_report,
            &timing,
            buf,
        )?;
        mix_clip(&ctx, active, &timing, &segment, &mut mix, &mut counters)?;
    }

    if debug {
        let mut max_abs = 0.0f32;
        for &v in &mix {
            let a = v.abs();
            if a.is_finite() && a > max_abs {
                max_abs = a;
            }
        }
        // One summary per render task, not repeated for identical counts: `pass_summary!` prints
        // only when the counts change. `frames` is deliberately not a count (it is the input
        // size and differs per pass), and the peak is whole dBFS (-120 = silent) so the count
        // vector can be stable (see docs page).
        crate::pass_summary!(
            "mixdown",
            peak_dbfs = peak_dbfs_bucket(max_abs),
            considered = counters.considered,
            decoded = counters.decoded,
            mixed = counters.mixed,
            cache_reused = counters.cache_reused,
            cache_stored = counters.cache_stored,
        );
        log::trace!(
            "mixdown: rendered window start_sec={:.3} end_sec={:.3} sr={}",
            start_sec,
            end_sec,
            out_rate,
        );
    }

    mix_progress.finish();

    pitch_report.finalize();
    Ok(MixdownRenderOutput {
        sample_rate: out_rate,
        channels: out_channels,
        duration_sec,
        samples: mix,
        pitch_edit_application: pitch_report,
    })
}

/// Folds a peak into a whole-dBFS count (clamped to `0` above, silence is `-120`). Needed so the
/// `pass_summary!` dedup key can ever repeat (see docs page).
fn peak_dbfs_bucket(max_abs: f32) -> u64 {
    // Check non-finite and zero first: `log10(0)` is -inf and `as i64` would be undefined; same
    // for NaN.
    if !max_abs.is_finite() || max_abs <= 0.0 {
        return 120;
    }
    let db = 20.0 * (max_abs as f64).log10();
    let level = db.round();
    // Count "dB below zero": `pass_summary!` fields are `u64` (no negatives), and the value is
    // positive and larger = quieter (120 means silent, unlike `peak_1e6` where 0 did).
    if level >= 0.0 {
        0
    } else {
        (-level).min(120.0) as u64
    }
}

#[cfg(test)]
mod tests;
