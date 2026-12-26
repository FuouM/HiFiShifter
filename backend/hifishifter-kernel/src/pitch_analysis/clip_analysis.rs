//! Per-clip analysis: decode, F0 + level extraction, grid alignment and draft warm-up.
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_analysis/clip_analysis.md

use super::cache::{
    clip_pitch_cache_key, clip_pitch_key, get_clip_level_global, get_clip_pitch_midi_global,
    global_cache, store_clip_pitch_cache, CachedClipPitch,
};
use super::clip_jobs::current_pitch_generation;
use super::hz_to_midi;
use crate::state::{Clip, TimelineState};
use crate::sync::MutexExt;
use std::path::Path;

/// Analysis result of one decode: `midi` is empty when FCPE is unavailable or fails.
pub struct ClipPitchAnalysis {
    pub midi: Vec<f32>,
    pub level: Vec<f32>,
}

/// Per-frame original level analysis (source of DYN's `dyn_orig`): window 20 ms, **peak**
/// (`max|x|`), 1.0 = 0 dBFS, frame count `ceil(frames * 1000 / (sample_rate * fp_ms))`. The time
/// grid uses real division, never a rounded hop (see the design notes page).
pub fn compute_frame_levels(mono: &[f32], sample_rate: u32, frame_period_ms: f64) -> Vec<f32> {
    const WINDOW_MS: f64 = 20.0;
    let fp = frame_period_ms.max(0.1);
    let sr = sample_rate.max(1) as f64;
    if mono.is_empty() {
        return Vec::new();
    }
    // Real-valued hop (samples/frame): the sole source of the time grid, never rounded.
    let hop_samples_f = (fp / 1000.0) * sr;
    let window_samples = (((WINDOW_MS / 1000.0) * sr).round() as usize).max(1);
    // Frame count = ceil(samples / real hop); do not round the hop first (a 40 s clip would
    // gain 19 frames). A relative epsilon absorbs float residue so exact multiples add no frame.
    let total_hops = (((mono.len() as f64) / hop_samples_f) - 1e-9)
        .ceil()
        .max(1.0) as usize;

    // Window max|x| via a monotonic queue in one linear scan; it stores `(index, |x|)` to avoid
    // a full-length `|x|` copy.
    let mut out = Vec::with_capacity(total_hops);
    let mut deque: std::collections::VecDeque<(usize, f64)> = std::collections::VecDeque::new();
    let mut next_push: usize = 0;

    for hop in 0..total_hops {
        // Frame center = hop x real hop length: no accumulated rounding error.
        let center = hop as f64 * hop_samples_f + hop_samples_f * 0.5;
        let start = (center - window_samples as f64 * 0.5).max(0.0) as usize;
        let end = ((center + window_samples as f64 * 0.5) as usize).min(mono.len());
        if end <= start {
            out.push(0.0);
            continue;
        }
        // Advance the right end of the queue to `end` (kept decreasing).
        while next_push < end {
            let a = (mono[next_push] as f64).abs();
            let v = if a.is_finite() { a } else { 0.0 };
            while let Some(&(_, back_v)) = deque.back() {
                if back_v <= v {
                    deque.pop_back();
                } else {
                    break;
                }
            }
            deque.push_back((next_push, v));
            next_push += 1;
        }
        // Pop indices that slid out of the window's left end.
        while let Some(&(front, _)) = deque.front() {
            if front < start {
                deque.pop_front();
            } else {
                break;
            }
        }
        let peak = deque.front().map(|&(_, v)| v).unwrap_or(0.0);
        out.push(if peak.is_finite() { peak as f32 } else { 0.0 });
    }
    out
}

/// Align the f0 curve to the level curve's frame grid (the level wins: its count is defined by
/// the real sample count, see [`compute_frame_levels`]). Returns `Some((original, aligned))`
/// when it changed anything.
pub fn align_to_level_grid(midi: &mut Vec<f32>, level_frames: usize) -> Option<(usize, usize)> {
    if midi.is_empty() || midi.len() == level_frames {
        return None;
    }
    let before = midi.len();
    if before < level_frames {
        // Pad 0 = "no F0 in this frame" (how the detector itself expresses silence).
        midi.resize(level_frames, 0.0);
    } else {
        midi.truncate(level_frames);
    }
    Some((before, level_frames))
}

/// Per-frame level and MIDI pitch, computed synchronously on a cache miss. For user-triggered
/// one-off tasks (syllable analysis); the render path should use `schedule_clip_pitch_jobs`.
pub fn analyze_clip_for_syllables(
    clip: &Clip,
    frame_period_ms: f64,
) -> Option<(Vec<f32>, Vec<f32>)> {
    if let (Some(level), Some(pitch)) = (
        get_clip_level_global(clip, frame_period_ms),
        get_clip_pitch_midi_global(clip, frame_period_ms),
    ) {
        return Some((level, pitch));
    }
    let analysis = analyze_clip_pitch_and_level(clip, frame_period_ms)?;
    if analysis.level.is_empty() {
        return None;
    }
    Some((analysis.level, analysis.midi))
}

/// Like [`analyze_clip_for_syllables`] but does **not** write the global render cache.
pub fn analyze_clip_for_syllables_isolated(
    clip: &Clip,
    frame_period_ms: f64,
    cancelled: &dyn Fn() -> bool,
) -> Option<(Vec<f32>, Vec<f32>)> {
    let analysis = analyze_clip_pitch_and_level_cancellable(clip, frame_period_ms, cancelled)?;
    if analysis.level.is_empty() {
        return None;
    }
    Some((analysis.level, analysis.midi))
}

/// Analyze one clip's source audio into a **pitch curve + per-frame level** from one decode.
/// Defaults to the chunked streaming path (`crate::streaming_pitch`);
/// `HIFISHIFTER_PITCH_CHUNK_SEC=0` falls back to one-shot whole-file analysis.
pub fn analyze_clip_pitch_and_level(
    clip: &Clip,
    frame_period_ms: f64,
) -> Option<ClipPitchAnalysis> {
    analyze_clip_pitch_and_level_cancellable(clip, frame_period_ms, &|| false)
}

/// Like [`analyze_clip_pitch_and_level`], but cancellable between chunks; `None` when cancelled.
pub fn analyze_clip_pitch_and_level_cancellable(
    clip: &Clip,
    frame_period_ms: f64,
    cancelled: &dyn Fn() -> bool,
) -> Option<ClipPitchAnalysis> {
    let ck = clip_pitch_key(clip, frame_period_ms)?;
    let source_path = clip.source_path.as_deref()?;
    let want_pitch = crate::fcpe_onnx::is_available();

    let (f0_hz, level, was_cancelled) = if crate::pitch_config::PitchAnalysisConfig::global()
        .chunking_enabled
    {
        let mut source = crate::streaming_pitch::MediaFileSource::new(Path::new(source_path));
        let params = crate::streaming_pitch::StreamParams {
            analysis_rate: ck.sample_rate,
            frame_period_ms: ck.frame_period_ms,
            want_pitch,
            chunking: crate::streaming_pitch::Chunking::from_config(),
            estimator: &crate::streaming_pitch::FcpeEstimator,
            cancelled,
        };
        match crate::streaming_pitch::analyze_streaming(&mut source, &params) {
            Ok(streamed) => {
                log::debug!(
                        "[pitch_clip] streamed analysis for clip '{}': {} pitch frames, {} level frames",
                        clip.name,
                        streamed.f0_hz.len(),
                        streamed.level.len()
                    );
                (streamed.f0_hz, streamed.level, streamed.cancelled)
            }
            Err(e) => {
                // A real failure, rate-limited so one bad source does not drown other errors.
                crate::log_limiter::emit_limited_key(
                    log::Level::Error,
                    "pitch_clip.stream-analysis-failed",
                    format_args!(
                        "[pitch_clip] streaming analysis failed for clip '{}' ({}): {}",
                        clip.name, clip.id, e
                    ),
                );
                return None;
            }
        }
    } else {
        let (f0_hz, level) = analyze_whole_source(
            Path::new(source_path),
            ck.sample_rate,
            ck.frame_period_ms,
            want_pitch,
        )?;
        (f0_hz, level, false)
    };

    if was_cancelled {
        log::debug!(
            "[pitch_clip] analysis cancelled for clip '{}', discarding partial result",
            clip.name
        );
        return None;
    }

    if want_pitch && f0_hz.len() < 2 {
        crate::log_limiter::emit_limited_key(
            log::Level::Warn,
            "pitch_clip.few-f0-frames",
            format_args!(
                "[pitch_clip] FCPE returned too few frames for clip '{}'",
                clip.name
            ),
        );
    }
    let midi = clip_midi_from_f0(&f0_hz, level.len(), ck.frame_period_ms);
    Some(ClipPitchAnalysis { midi, level })
}

/// [`analyze_clip_pitch_and_level`] over any source of samples, chunked, for a caller that
/// decoded the media itself. Without a detector the pitch curve is empty.
pub fn analyze_source_pitch_and_level<S: crate::streaming_pitch::SampleSource>(
    source: &mut S,
    frame_period_ms: f64,
) -> Result<ClipPitchAnalysis, String> {
    let params = crate::streaming_pitch::StreamParams {
        analysis_rate: super::cache::ANALYSIS_RATE,
        frame_period_ms,
        want_pitch: crate::fcpe_onnx::is_available(),
        chunking: crate::streaming_pitch::Chunking::from_config(),
        estimator: &crate::streaming_pitch::FcpeEstimator,
        cancelled: &|| false,
    };
    let streamed = crate::streaming_pitch::analyze_streaming(source, &params)?;
    let midi = clip_midi_from_f0(&streamed.f0_hz, streamed.level.len(), frame_period_ms);
    Ok(ClipPitchAnalysis {
        midi,
        level: streamed.level,
    })
}

/// The clip pitch curve of an analysis: MIDI per frame on the grid of the level curve
/// (`level_frames`), 0 = no pitch. Empty when the detector gave no curve: the level is a valuable
/// product on its own.
pub fn clip_midi_from_f0(f0_hz: &[f64], level_frames: usize, frame_period_ms: f64) -> Vec<f32> {
    let mut midi: Vec<f32> = Vec::new();
    if f0_hz.len() >= 2 {
        midi = f0_hz.iter().map(|&hz| hz_to_midi(hz)).collect();
    }

    // -- Frame grid: `midi` and `level` must be frame-aligned (the single enforcement point) --
    // The level wins: pad a short midi with 0, truncate a long one, never pad the level.
    if let Some((before, after)) = align_to_level_grid(&mut midi, level_frames) {
        log::debug!("[pitch_clip] aligned the f0 grid to the level grid: {before} -> {after}");
    }

    // The cache stores the full-source curve; trim + rate resample happen on demand.

    // Small gap fill.
    let gap_ms = crate::env_config::fcpe_f0_gap_ms()
        .unwrap_or(0.0)
        .clamp(0.0, 200.0);
    if gap_ms > 0.0 {
        let gap_frames = ((gap_ms / frame_period_ms.max(0.1)).round() as isize).max(1) as usize;
        let mut last = 0.0f32;
        let mut zeros = 0usize;
        for v in midi.iter_mut() {
            if *v > 0.0 {
                last = *v;
                zeros = 0;
            } else {
                zeros += 1;
                if zeros <= gap_frames && last > 0.0 {
                    *v = last;
                }
            }
        }
    }
    midi
}

/// One-shot whole-file analysis: the `HIFISHIFTER_PITCH_CHUNK_SEC=0` escape valve and the
/// reference for chunked results. Memory grows linearly with material length (about 1.9 GB for
/// 1 hour of stereo), so it is off by default; add analysis logic to the chunked path instead.
fn analyze_whole_source(
    source_path: &Path,
    analysis_rate: u32,
    frame_period_ms: f64,
    want_pitch: bool,
) -> Option<(Vec<f64>, Vec<f32>)> {
    let (in_rate, in_channels, pcm) =
        crate::audio_utils::decode_audio_f32_interleaved(source_path).ok()?;
    let in_channels_usize = (in_channels as usize).max(1);
    if pcm.len() / in_channels_usize < 2 {
        return None;
    }
    // At equal rates `linear_resample_interleaved` would copy the whole decode; move it instead.
    let analysis_pcm = if in_rate == analysis_rate {
        pcm
    } else {
        let resampled = crate::mixdown::linear_resample_interleaved(
            &pcm,
            in_channels_usize,
            in_rate,
            analysis_rate,
        );
        // Release the decode buffer explicitly (it is the whole stereo PCM on long material).
        drop(pcm);
        resampled
    };
    let analysis_channels = in_channels_usize;

    let analysis_frames = analysis_pcm.len() / analysis_channels;
    if analysis_frames < 2 {
        return None;
    }

    // -- Downmix to mono (f32, not f64: FCPE takes f32; accumulation still uses f64 scalars) --
    let mut mono: Vec<f32> = Vec::with_capacity(analysis_frames);
    for f in 0..analysis_frames {
        let base = f * analysis_channels;
        let mut sum = 0.0f32;
        for c in 0..analysis_channels {
            sum += analysis_pcm[base + c];
        }
        mono.push(sum / analysis_channels as f32);
    }
    // Interleaved PCM is no longer needed.
    drop(analysis_pcm);

    // remove DC + clamp like other WORLD callers
    let mut mean = 0.0f64;
    for &v in &mono {
        mean += v as f64;
    }
    mean /= mono.len().max(1) as f64;

    let mut max_abs = 0.0f64;
    for &v in &mono {
        let a = (v as f64 - mean).abs();
        if a.is_finite() && a > max_abs {
            max_abs = a;
        }
    }
    let scale = if max_abs.is_finite() && max_abs > 1.0 {
        (1.0 / max_abs).clamp(0.0, 1.0)
    } else {
        1.0
    };

    // -- Per-frame level (DYN baseline) --
    // Use the DC-removed but **unnormalized** signal (normalization would destroy the absolute
    // meaning of DYN); compute the level first, then normalize `mono` in place.
    let level: Vec<f32> = {
        let dc_removed: Vec<f32> = mono.iter().map(|&v| (v as f64 - mean) as f32).collect();
        compute_frame_levels(&dc_removed, analysis_rate, frame_period_ms)
    };

    let mut f0_hz: Vec<f64> = Vec::new();
    if want_pitch {
        for v in mono.iter_mut() {
            *v = (((*v as f64 - mean) * scale) as f32).clamp(-1.0, 1.0);
        }
        match crate::fcpe_onnx::infer_f0_hz_f32(
            &mono,
            analysis_rate,
            frame_period_ms.max(0.1),
            crate::fcpe_onnx::FCPE_F0_MIN_HZ,
            crate::fcpe_onnx::FCPE_F0_MAX_HZ,
        ) {
            Ok(f0) => f0_hz = f0,
            Err(e) => {
                crate::log_limiter::emit_limited_key(
                    log::Level::Error,
                    "pitch_clip.fcpe-inference-failed",
                    format_args!("[pitch_clip] FCPE inference failed: {e}"),
                );
            }
        }
    }

    Some((f0_hz, level))
}

/// Compatibility wrapper: pitch curve only; None when FCPE is unavailable or inference fails.
pub fn compute_clip_pitch_midi(clip: &Clip, frame_period_ms: f64) -> Option<Vec<f32>> {
    let analysis = analyze_clip_pitch_and_level(clip, frame_period_ms)?;
    if analysis.midi.is_empty() {
        return None;
    }
    Some(analysis.midi)
}

/// Warm the content cache on an isolated draft, without live timeline locks.
///
/// The MCP query path works on a cloned draft: this is the synchronous
/// cache-to-root step that lets a following `get_param_frames` see the
/// published `pitch_orig` without waiting for the engine worker.
pub fn prepare_draft_pitch(tl: &mut TimelineState, root: &str) -> bool {
    let fp = tl.frame_period_ms();
    let key = crate::pitch_analysis::build_root_pitch_key(tl, root);
    let layout = crate::pitch_analysis::build_root_pitch_layout_key(tl, root);
    if tl.params_by_root_track.get(root).is_some_and(|p| {
        p.pitch_orig_key.as_deref() == Some(key.as_str())
            && p.pitch_layout_key.as_deref() == Some(layout.as_str())
    }) {
        return true;
    }
    let generation = current_pitch_generation();
    for clip in crate::pitch_analysis::pitch_source_projection(tl, root) {
        let Some(ck) = clip_pitch_cache_key(clip, fp) else {
            continue;
        };
        if global_cache()
            .lock_or_recover()
            .get(&ck)
            .is_some_and(|v| !v.midi.is_empty())
        {
            continue;
        }
        let Some(a) = analyze_clip_pitch_and_level_cancellable(clip, fp, &|| {
            current_pitch_generation() != generation
        }) else {
            continue;
        };
        if generation != current_pitch_generation() {
            return false;
        }
        if !a.midi.is_empty() {
            store_clip_pitch_cache(CachedClipPitch {
                key: ck,
                midi: a.midi,
                level: a.level,
            });
        }
    }
    let Some(assembly) = crate::editor::pitch_ledger::assemble(tl, root) else {
        return false;
    };
    if !assembly.all_cache_hit {
        return false;
    }
    tl.ensure_params_for_root(root);
    if let Some(p) = tl.params_by_root_track.get_mut(root) {
        crate::editor::pitch_ledger::apply_assembled_pitch(p, &assembly.baseline);
        p.has_pitch_adjustment_active = assembly.has_pitch_adjustment;
    }
    true
}

#[cfg(test)]
mod tests;
