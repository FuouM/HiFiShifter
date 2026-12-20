//! Offline timeline mixdown: the file entry stays independent; the host entry only consumes
//! explicitly authorized PCM.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown.md

use crate::encode::{create_encoder, ChannelMode, EncodeError, OutputSpec};
use crate::gain::GainScope;
use crate::state::{TimelineState, Track};
use crate::sync::MutexExt;
use crate::time_stretch::{time_stretch_interleaved, StretchAlgorithm};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

// -- export format and quality preset --

/// Quality preset (realtime preview vs. final export).
///
/// Currently a placeholder: `render_mixdown_interleaved` never reads
/// [`MixdownOptions::quality_preset`], so changing it does not change the output. Do not
/// assume behavior differences from it (see docs page).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QualityPreset {
    /// Fast mode for playback preview (default).
    #[default]
    Realtime,
    /// Highest quality, for final export.
    Export,
}

#[derive(Debug, Clone)]
pub struct MixdownOptions {
    pub sample_rate: u32,
    pub start_sec: f64,
    pub end_sec: Option<f64>,
    pub stretch: StretchAlgorithm,
    pub apply_pitch_edit: bool,
    /// Export encoding (format / bit depth / bitrate / dither / channels), see
    /// `crate::encode::OutputSpec`.
    pub output: OutputSpec,
    /// Quality preset, default [`QualityPreset::Realtime`].
    ///
    /// Not consumed yet, see [`QualityPreset`]; callers keep passing it correctly.
    pub quality_preset: QualityPreset,
    /// Optional cancel flag: when true, rendering stops with `export_cancelled`.
    pub cancel_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Optional progress callback with the overall progress (`0.0..=1.0`, non-decreasing).
    ///
    /// For `render_mixdown_to_file` it is mix phase `[0, 0.92]` + encode phase `(0.92, 1.0]`,
    /// throttled (>= 50 ms) internally. Called directly, `render_mixdown_interleaved` reports
    /// the mix ratio only, unthrottled. Separate from `renderer::progress` (see docs page).
    pub progress: Option<ProgressCallback>,
    /// Gain ownership: AppOwned multiplies item x take x track itself; HostOwned (ARA) stays dry.
    pub gain_scope: GainScope,
    /// Optional reuse/backfill statistics of the whole-clip render cache. Export reports
    /// "reused N clips" from it (same measure as `ClipOutcome::DiskHit`); tests observe reuse
    /// directly through it.
    pub cache_stats: Option<Arc<MixdownCacheStats>>,
}

/// Reuse/backfill counters of the whole-clip render cache (readable across threads).
#[derive(Debug, Default)]
pub struct MixdownCacheStats {
    /// Clips that hit and used the cached output (decode/resample/stretch/pitch-edit DSP skipped).
    pub reused: std::sync::atomic::AtomicU32,
    /// Clips backfilled into the disk cache by this render.
    pub stored: std::sync::atomic::AtomicU32,
}

impl MixdownCacheStats {
    /// Current counters `(reused, stored)`.
    pub fn snapshot(&self) -> (u32, u32) {
        (
            self.reused.load(Ordering::Relaxed),
            self.stored.load(Ordering::Relaxed),
        )
    }
}

#[derive(Debug, Clone)]
pub struct MixdownResult {
    pub sample_rate: u32,
    pub duration_sec: f64,
    /// Exported channel count after any Mono downmix (diagnostic/metadata field).
    pub channels: u16,
    /// Bytes written.
    pub bytes_written: u64,
}

fn mixdown_cancelled(opts: &MixdownOptions) -> bool {
    opts.cancel_flag
        .as_ref()
        .map(|flag| flag.load(Ordering::Relaxed))
        .unwrap_or(false)
}

/// Export progress callback (value always in `0.0..=1.0`). A newtype so `MixdownOptions`
/// keeps its derived `Debug` (`Arc<dyn Fn>` has none).
#[derive(Clone)]
pub struct ProgressCallback(Arc<dyn Fn(f64) + Send + Sync>);

impl ProgressCallback {
    /// Builds from a closure.
    pub fn new<F>(callback: F) -> Self
    where
        F: Fn(f64) + Send + Sync + 'static,
    {
        Self(Arc::new(callback))
    }

    /// Invokes the callback.
    pub fn call(&self, progress: f64) {
        (self.0)(progress);
    }
}

impl std::fmt::Debug for ProgressCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProgressCallback(..)")
    }
}

/// Share of the mix phase in the overall progress; the rest `(MIX_PHASE_END, 1.0]` is the
/// encode/write phase. Mixing dominates (decode, stretch/pitch DSP, formant), so 8% is enough
/// for encoding.
const MIX_PHASE_END: f64 = 0.92;

/// Progress throttle interval: the kernel loop checks every 4096 frames (a dozen or so per
/// second for 1 h of 44.1k material), which would flood IPC unthrottled.
const PROGRESS_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

/// Progress throttle: limits callback frequency and keeps progress non-decreasing. Phase
/// boundaries (start `0.0`, mix->encode switch, end `1.0`) go through [`Self::report_forced`]
/// so the throttle cannot swallow them.
struct ProgressThrottle {
    callback: Option<ProgressCallback>,
    last_value: f64,
    last_at: Option<Instant>,
}

impl ProgressThrottle {
    fn new(callback: Option<ProgressCallback>) -> Self {
        Self {
            callback,
            last_value: f64::NEG_INFINITY,
            last_at: None,
        }
    }

    /// Normal report: throttled and monotonic.
    fn report(&mut self, value: f64) {
        self.emit(value, false);
    }

    /// Forced report: skips the throttle (still non-decreasing).
    fn report_forced(&mut self, value: f64) {
        self.emit(value, true);
    }

    fn emit(&mut self, value: f64, force: bool) {
        let Some(callback) = &self.callback else {
            return;
        };
        let value = value.clamp(0.0, 1.0);
        if value < self.last_value {
            return;
        }
        let now = Instant::now();
        if !force {
            if let Some(last_at) = self.last_at {
                if now.duration_since(last_at) < PROGRESS_MIN_INTERVAL {
                    return;
                }
            }
        }
        self.last_value = value;
        self.last_at = Some(now);
        callback.call(value);
    }
}

/// Report entry of the throttle shared across threads (export holds it across `spawn_blocking`).
fn report_shared(throttle: &Arc<Mutex<ProgressThrottle>>, value: f64, force: bool) {
    let mut guard = throttle.lock_or_recover();
    if force {
        guard.report_forced(value);
    } else {
        guard.report(value);
    }
}

/// Mix-phase progress reporting (mix ratio in `0.0..=1.0`), counted per clip rather than by
/// output frames. `begin_clip` runs at the start of every iteration, so skipped clips are
/// still counted (see docs page).
struct MixdownProgress<'a> {
    total_clips: f64,
    callback: Option<&'a ProgressCallback>,
}

impl<'a> MixdownProgress<'a> {
    fn new(total_clips: usize, callback: Option<&'a ProgressCallback>) -> Self {
        Self {
            total_clips: total_clips.max(1) as f64,
            callback,
        }
    }

    /// Enters clip `index` (= the first `index` clips are done).
    fn begin_clip(&self, index: usize) {
        self.emit(index as f64 / self.total_clips);
    }

    /// Clip `index` has mixed `frames_done / frames_total` frames.
    fn report_intra(&self, index: usize, frames_done: usize, frames_total: usize) {
        let intra = frames_done as f64 / frames_total.max(1) as f64;
        self.emit((index as f64 + intra.clamp(0.0, 1.0)) / self.total_clips);
    }

    /// All clips done.
    fn finish(&self) {
        self.emit(1.0);
    }

    fn emit(&self, value: f64) {
        if let Some(callback) = self.callback {
            callback.call(value.clamp(0.0, 1.0));
        }
    }
}

fn clamp11(x: f32) -> f32 {
    x.clamp(-1.0, 1.0)
}

/// Samples an automation curve in mixdown (same logic as sample_automation_curve in mix.rs).
fn sample_automation_curve_at_sec(
    curve: Option<&[f32]>,
    abs_sec: f64,
    frame_period_ms: f64,
    default_value: f32,
) -> f32 {
    let Some(curve) = curve else {
        return default_value;
    };
    if curve.is_empty() {
        return default_value;
    }
    let fp = frame_period_ms.max(0.1);
    let idx_f = (abs_sec.max(0.0) * 1000.0) / fp;
    if !idx_f.is_finite() {
        return default_value;
    }
    let last = curve.len().saturating_sub(1);
    let i0 = (idx_f as usize).min(last);
    let i1 = (i0 + 1).min(last);
    // Out of range i0 is clamped to the last index and frac would diverge: clamp it to keep the
    // "hold last value" semantics of the realtime sampler in mix.rs (or export volume blows up).
    let frac = ((idx_f - i0 as f64) as f32).clamp(0.0, 1.0);
    let a = curve.get(i0).copied().unwrap_or(default_value);
    let b = curve.get(i1).copied().unwrap_or(a);
    a + (b - a) * frac
}

/// Gain of the dynamics (DYN) curve at an absolute second. Same semantics as the realtime
/// engine's `audio_engine::mix::dyn_gain_at` (curve/baseline/sentinel guards and
/// `target / max(original, silence floor)`); change both sides together.
fn dyn_gain_at_sec(
    dyn_curve: Option<&[f32]>,
    dyn_orig_curve: Option<&[f32]>,
    abs_sec: f64,
    frame_period_ms: f64,
) -> f32 {
    // No curve: this track group does not use dynamics.
    if dyn_curve.is_none_or(|c| c.is_empty()) {
        return 1.0;
    }
    // DYN-specific sampler (out of range falls back to the sentinel, no hold), same source as
    // `audio_engine::mix::dyn_gain_at`, so the last target level is not held past the curve end.
    let target = crate::renderer::common_params::sample_dyn_curve_at_sec(
        dyn_curve,
        abs_sec,
        frame_period_ms,
    );
    if target < 0.0 {
        // Sentinel: keep the original. Defensive fallback; the curve is normally resolved at
        // assembly (see `resolve_dyn_sentinels_for_audio`).
        return 1.0;
    }
    // No baseline (analysis not ready): 1.0, never invent gain.
    let Some(orig_curve) = dyn_orig_curve.filter(|c| !c.is_empty()) else {
        return 1.0;
    };
    let orig = sample_automation_curve_at_sec(
        Some(orig_curve),
        abs_sec,
        frame_period_ms,
        // 0.0 = "no baseline data for this frame" (as in mix.rs). DYN_SILENCE_FLOOR would turn
        // no-data frames into no-content frames and reject any target above -60 dBFS.
        0.0,
    );
    crate::renderer::common_params::compute_dyn_gain(target, orig)
}

pub fn linear_resample_interleaved(
    input: &[f32],
    channels: usize,
    in_rate: u32,
    out_rate: u32,
) -> Vec<f32> {
    if input.is_empty() || channels == 0 {
        return vec![];
    }
    if in_rate == out_rate {
        return input.to_vec();
    }

    let in_frames = input.len() / channels;
    if in_frames < 2 {
        return input.to_vec();
    }

    let ratio = out_rate as f64 / in_rate as f64;
    let out_frames = ((in_frames as f64) * ratio).round().max(1.0) as usize;
    let mut out = vec![0.0f32; out_frames * channels];

    for of in 0..out_frames {
        let t_in = (of as f64) / ratio;
        let mut i0 = t_in as usize; // floor
        let frac = (t_in - (i0 as f64)) as f32;
        i0 = i0.min(in_frames - 1); // clamp the upper bound
        let i1 = (i0 + 1).min(in_frames - 1);

        // Hoist the multiplication base out of the channel loop.
        let base0 = i0 * channels;
        let base1 = i1 * channels;
        let out_base = of * channels;

        for ch in 0..channels {
            let a = input[base0 + ch];
            let b = input[base1 + ch];
            out[out_base + ch] = a + (b - a) * frac;
        }
    }

    out
}

pub fn reverse_interleaved_frames(samples: &mut [f32], channels: usize) {
    if channels == 0 {
        return;
    }
    let frames = samples.len() / channels;
    for i in 0..(frames / 2) {
        let li = i * channels;
        let ri = (frames - 1 - i) * channels;
        for ch in 0..channels {
            samples.swap(li + ch, ri + ch);
        }
    }
}

/// Loop source: builds a segment from the full media PCM that wraps modulo the whole file.
///
/// For consumed source frame f: forward `idx(f) = floor_mod(anchor + f, total)`, reverse
/// `idx(f) = floor_mod(anchor - 1 - f, total)`; the forward anchor is `round(source_start *
/// in_rate)`, the reverse anchor `round(source_end * in_rate)` (exclusive end). Output stays in
/// natural time order (reverse is already in the decreasing indices). Copied in `extend_from_slice`
/// chunks between wrap points instead of per-frame modulo.
pub fn build_loop_tiled_segment(
    pcm: &[f32],
    channels: usize,
    anchor_frame_exclusive: i64,
    reversed: bool,
    out_source_frames: usize,
) -> Vec<f32> {
    let mut out = Vec::new();
    if channels == 0 || pcm.is_empty() {
        return out;
    }
    let total = (pcm.len() / channels) as i64;
    if total <= 0 {
        return out;
    }
    out.reserve(out_source_frames.saturating_mul(channels));
    // Start index (source frame of the first written frame, normalized into [0, total)):
    let mut idx = if reversed {
        (anchor_frame_exclusive - 1).rem_euclid(total)
    } else {
        anchor_frame_exclusive.rem_euclid(total)
    };
    let mut remaining = out_source_frames as i64;
    while remaining > 0 {
        // Frames copyable contiguously: min(distance to the file edge, remaining need).
        // Forward runs upward [idx, idx+run); reverse runs downward [idx-run+1, idx] (frame order
        // is then reversed in place, keeping samples within a frame paired).
        let run = if reversed {
            (idx + 1).min(remaining)
        } else {
            (total - idx).min(remaining)
        };
        let (base, end_base) = if reversed {
            let start_frame = (idx + 1 - run) as usize;
            (start_frame * channels, (idx as usize + 1) * channels)
        } else {
            (
                (idx as usize) * channels,
                (idx as usize + run as usize) * channels,
            )
        };
        out.extend_from_slice(&pcm[base..end_base]);
        if reversed {
            // Reverse the frame order of the just-appended run in place (channels swap as a unit).
            let len = out.len();
            let block = &mut out[len - (run as usize) * channels..];
            let half = run as usize / 2;
            for f in 0..half {
                let a = f * channels;
                let b = (run as usize - 1 - f) * channels;
                for c in 0..channels {
                    block.swap(a + c, b + c);
                }
            }
        }
        remaining -= run;
        // Advance and wrap (forward past the end returns to 0; reverse past 0 returns to the end).
        idx = if reversed {
            (idx - run).rem_euclid(total)
        } else {
            (idx + run) % total
        };
    }
    out
}

/// The set of frames a clip reads from its source (absolute source-domain frames). One
/// function decides it for both kernel and caller (see docs page).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceRead {
    /// The clip reads no source sample (window outside the media / media too short).
    None,
    /// Reads the `range`.
    Frames(std::ops::Range<usize>),
    /// Needs the whole media: after loop wrapping the frame set is no longer one interval.
    WholeMedia,
}

/// Geometry of the loop-source tiled segment: `(clip-local offset in seconds of the window
/// start, absolute anchor of the first frame, consumed source frames)`.
///
/// Loop wraps modulo the whole file (forward `floor_mod(anchor + f, D)`, reverse
/// `floor_mod(anchor - 1 - f, D)`), and only the export window intersected with the clip is
/// materialized, with the window start quantized to a 1 s grid. One function must provide these
/// numbers for segment building, formant cache key and fade/curve phase (see docs page).
pub fn clip_loop_tile(
    clip: &crate::state::Clip,
    in_rate: u32,
    total_frames: usize,
    window: (f64, f64),
) -> (f64, i64, usize) {
    let (start_sec, end_sec) = window;
    let rate = f64::from(in_rate.max(1));
    let total_sec = total_frames as f64 / rate;
    let playback_rate = {
        let value = clip.playback_rate as f64;
        if value.is_finite() && value > 0.0 {
            value
        } else {
            1.0
        }
    };
    let anchor_frame: i64 = if clip.reversed {
        (clip.source_end_sec.min(total_sec) * rate).round() as i64
    } else {
        (clip.source_start_sec * rate).round() as i64
    };
    // Quantize window start/end to a fixed 1 s grid.
    const LOOP_SEG_QUANTUM_SEC: f64 = 1.0;
    let clip_start_sec = clip.start_sec.max(0.0);
    let clip_timeline_len_sec = clip.length_sec.max(0.0);
    let local_start = (start_sec - clip_start_sec).max(0.0);
    let local_end = (end_sec - clip_start_sec).min(clip_timeline_len_sec);
    let q_start = (local_start - local_start % LOOP_SEG_QUANTUM_SEC).max(0.0);
    let q_end = ((local_end / LOOP_SEG_QUANTUM_SEC).ceil() * LOOP_SEG_QUANTUM_SEC)
        .min(clip_timeline_len_sec.max(0.0));
    let seg_len = (q_end - q_start).max(0.0);
    let skip_src_frames = (q_start * playback_rate * rate).round() as i64;
    let advanced_anchor = if clip.reversed {
        anchor_frame - skip_src_frames
    } else {
        anchor_frame + skip_src_frames
    };
    let out_source_frames = ((seg_len * playback_rate * rate).ceil().max(2.0)) as usize;
    (q_start, advanced_anchor, out_source_frames)
}

/// The source frame interval a clip reads: the single criterion shared by kernel slicing and
/// the caller's window fetch.
///
/// `window` is the project time window (seconds) of this render. The non-Loop read set does not
/// depend on it; the Loop tiled segment slides with it, see [`clip_loop_tile`]. Loop needs the
/// whole media only when wrapping makes the set `[a, D) U [0, b)` (see docs page).
pub fn clip_source_read(
    clip: &crate::state::Clip,
    in_rate: u32,
    total_frames: usize,
    window: (f64, f64),
) -> SourceRead {
    if in_rate == 0 || total_frames < 2 {
        return SourceRead::None;
    }
    let total_sec = total_frames as f64 / f64::from(in_rate);
    let (win_start_sec, win_end_sec) = crate::state::clip_playback_window_sec(clip);
    let slice_start_sec = win_start_sec.max(0.0);
    let src_end_limit_sec = win_end_sec.min(total_sec).max(slice_start_sec);
    let rate = f64::from(in_rate);
    if !clip.loop_enabled {
        // Non-Loop: slice by consumption window (forward [ss, ss+len*r), reverse [se-len*r, se),
        // clamped to the media; out-of-domain parts become leading/tail silence).
        if src_end_limit_sec - slice_start_sec <= 1e-9 {
            return SourceRead::None;
        }
        let first = (slice_start_sec * rate).floor().max(0.0) as usize;
        let last = (src_end_limit_sec * rate).ceil().max(first as f64) as usize;
        let last = last.min(total_frames);
        if last <= first {
            return SourceRead::None;
        }
        return SourceRead::Frames(first..last);
    }
    let (_, anchor, consumed) = clip_loop_tile(clip, in_rate, total_frames, window);
    if consumed >= total_frames {
        // A full lap or more: every source frame is read.
        return SourceRead::WholeMedia;
    }
    let total = total_frames as i64;
    if clip.reversed {
        // Reverse walks `consumed` frames down from anchor-1; crossing 0 wraps to the end.
        let last = (anchor - 1).rem_euclid(total) as usize;
        if last + 1 >= consumed {
            SourceRead::Frames((last + 1 - consumed)..(last + 1))
        } else {
            SourceRead::WholeMedia
        }
    } else {
        let first = anchor.rem_euclid(total) as usize;
        if first + consumed <= total_frames {
            SourceRead::Frames(first..(first + consumed))
        } else {
            SourceRead::WholeMedia
        }
    }
}

fn compute_track_gains(
    tracks: &[Track],
    gain_scope: GainScope,
) -> HashMap<String, (f32, bool, bool)> {
    // Shared with realtime playback / MIDI audition: parent chain, mute and solo rules live in
    // one place ([crate::state::compute_track_output_gains]). Only this scope's difference is
    // handled here: when the host already applied track faders, rendering must stay at 1.0.
    crate::state::compute_track_output_gains(tracks)
        .into_iter()
        .map(|(id, output)| {
            let gain = if gain_scope == GainScope::HostOwned {
                1.0
            } else {
                output.gain
            };
            (id, (gain, output.muted, output.solo_ok))
        })
        .collect()
}

pub fn clip_duration_sec_from_wav(sample_rate: u32, channels: u16, pcm: &[f32]) -> Option<f64> {
    let ch = channels as usize;
    if ch == 0 {
        return None;
    }
    media_duration_sec(sample_rate, channels, pcm.len() / ch)
}

/// Total media duration (seconds), from the total frame count regardless of the fetched
/// window (see docs page).
pub fn media_duration_sec(sample_rate: u32, channels: u16, total_frames: usize) -> Option<f64> {
    if sample_rate == 0 || channels == 0 || total_frames == 0 {
        return None;
    }
    Some(total_frames as f64 / sample_rate as f64)
}

/// Switch for export reusing the whole-clip render cache (default on).
/// `HIFISHIFTER_EXPORT_RENDER_CACHE=0|false|off|no` turns it off (quick rollback and sample-exact
/// A/B checks; see the reuse gate in [`render_mixdown_interleaved`]). The cache's own switch
/// (`RenderCacheSettings.enabled`) is checked in `render_cache`; when off, reads/writes degrade
/// to misses.
fn export_render_cache_reuse_enabled() -> bool {
    match std::env::var("HIFISHIFTER_EXPORT_RENDER_CACHE") {
        // The environment variable wins, for quick A/B and rollback without changing settings.
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        // Without the variable, follow the setting of the render-cache manager window (default on).
        Err(_) => crate::render_cache::export_reuse_enabled(),
    }
}

/// Whole-clip render cache key for export (same measure as preview/playback, see
/// [`crate::render_key`]). `None` = the clip takes no part in processor rendering (muted / no
/// source / no pitch edit needed), so there is no cache entry.
fn export_clip_render_cache_key(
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

/// Renders the timeline and writes it in the format of `opts.output` (WAV / MP3 / FLAC).
///
/// After `render_mixdown_interleaved` yields interleaved f32, an optional Mono downmix runs and
/// the matching `crate::encode` encoder quantizes, encodes and writes. On cancel the partial
/// file is deleted and `export_cancelled` is returned.
pub fn render_mixdown_to_file(
    timeline: &TimelineState,
    output_path: &Path,
    opts: MixdownOptions,
) -> Result<MixdownResult, String> {
    if mixdown_cancelled(&opts) {
        return Err("export_cancelled".to_string());
    }

    // Phases: mix 0..0.92, encode 0.92..1.0. The throttle is shared between both phases and so
    // guarantees monotonicity across them.
    let throttle = Arc::new(Mutex::new(ProgressThrottle::new(opts.progress.clone())));
    report_shared(&throttle, 0.0, true);

    // Mix phase: the `0..1` mix ratio is mapped to `0..MIX_PHASE_END` for the shared throttle.
    let mut mix_opts = opts.clone();
    mix_opts.progress = Some(ProgressCallback::new({
        let throttle = Arc::clone(&throttle);
        move |mix_fraction: f64| {
            report_shared(
                &throttle,
                mix_fraction.clamp(0.0, 1.0) * MIX_PHASE_END,
                false,
            );
        }
    }));

    let (out_rate, out_channels, duration_sec, mix) =
        render_mixdown_interleaved(timeline, mix_opts)?;

    if mixdown_cancelled(&opts) {
        return Err("export_cancelled".to_string());
    }

    // End of the mix phase: force-report the boundary so the throttle cannot swallow it.
    report_shared(&throttle, MIX_PHASE_END, true);

    // Mono downmix happens before the encode fork, outside the mix core (which is always stereo).
    let (mix, channels) = match opts.output.channel_mode {
        ChannelMode::Stereo => (mix, out_channels),
        ChannelMode::Mono => {
            if out_channels >= 2 {
                let nch = out_channels as usize;
                let mut mono = vec![0.0f32; mix.len() / nch];
                for (frame, chunk) in mix.chunks_exact(nch).enumerate() {
                    let sum: f32 = chunk.iter().sum();
                    mono[frame] = clamp11(sum / nch as f32);
                }
                (mono, 1u16)
            } else {
                (mix, out_channels)
            }
        }
    };

    let mut encoder = create_encoder(
        output_path,
        &opts.output,
        channels,
        out_rate,
        opts.cancel_flag.clone(),
    )
    .map_err(|e| e.to_string())?;

    // Push in chunks and honor cancel between them (WAV writes incrementally; MP3/FLAC buffer in
    // memory). WAV truncates/creates the target in create_encoder; MP3/FLAC write once in
    // finish(). So before that MP3/FLAC must not delete anything on cancel/failure: an overwrite
    // export would destroy the user's previous result.
    let mut output_touched = matches!(opts.output.format, crate::encode::OutputFormat::Wav);
    let encode_result: Result<u64, EncodeError> = {
        let chunk_samples = 8192usize * channels as usize;
        let mut offset = 0usize;
        loop {
            if mixdown_cancelled(&opts) {
                break Err(EncodeError::Cancelled);
            }
            let end = (offset + chunk_samples).min(mix.len());
            if let Err(e) = encoder.push(&mix[offset..end]) {
                break Err(e);
            }
            offset = end;
            // Encode-phase progress (throttled; monotonic `offset` => monotonic progress).
            report_shared(
                &throttle,
                MIX_PHASE_END + (offset as f64 / mix.len().max(1) as f64) * (1.0 - MIX_PHASE_END),
                false,
            );
            if offset >= mix.len() {
                output_touched = true;
                break encoder.finish().map(|summary| summary.bytes_written);
            }
        }
    };

    match encode_result {
        Ok(bytes_written) => {
            report_shared(&throttle, 1.0, true);
            Ok(MixdownResult {
                sample_rate: out_rate,
                duration_sec,
                channels,
                bytes_written,
            })
        }
        Err(e) => {
            if output_touched {
                let _ = std::fs::remove_file(output_path);
            }
            Err(e.to_string())
        }
    }
}

/// Host-authorized interleaved PCM window; the source identity is only for mapping and is never
/// opened as a file path.
///
/// `total_frames` (media length and wrap modulus) and `origin_frame` (source frame of
/// `samples[0]`) are explicit so a short region does not pay memory for the whole source.
/// [`Self::slice`] fails on out-of-range reads instead of clamping or zero padding; the window
/// size comes from [`clip_source_read`] (see docs page).
#[derive(Debug, Clone)]
pub struct MixdownPcm {
    pub sample_rate: u32,
    pub channels: u16,
    /// Total frames of the whole media (not `samples.len() / channels`).
    pub total_frames: usize,
    /// Source frame number of `samples[0]`.
    pub origin_frame: usize,
    /// Interleaved samples of this window; length = window frames x `channels`.
    pub samples: Arc<Vec<f32>>,
    /// Content identity: the only source of the DSP single-flight key and processor cache key,
    /// independent of which window was fetched.
    pub identity: SourceIdentity,
}

/// Content identity of a source: a host-declared generation (`version`) plus an existing
/// content fingerprint (`stamp`), instead of hashing all samples (see docs page).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceIdentity {
    /// Host-declared content generation (0 = never changed).
    pub version: u64,
    /// Generation fingerprint: catches "same generation but content rewritten in place".
    pub stamp: u64,
}

impl MixdownPcm {
    /// Whole media (window = everything): convenience constructor for the file entry and tests.
    pub fn whole(
        sample_rate: u32,
        channels: u16,
        samples: Vec<f32>,
        identity: SourceIdentity,
    ) -> Self {
        let total_frames = samples.len() / usize::from(channels.max(1));
        Self {
            sample_rate,
            channels,
            total_frames,
            origin_frame: 0,
            samples: Arc::new(samples),
            identity,
        }
    }

    /// Frames in this window.
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels)
    }

    /// Source frame interval covered by this window.
    pub fn window(&self) -> std::ops::Range<usize> {
        self.origin_frame..self.origin_frame + self.frames()
    }

    /// Source frames `[start, end)`; an error when the window does not cover them.
    pub fn slice(&self, start: usize, end: usize) -> Result<&[f32], String> {
        window_slice(
            &self.samples,
            usize::from(self.channels),
            self.window(),
            start,
            end,
        )
    }
}

/// Renders from the real source files, keeping the standalone app's decode and file-domain
/// cache behavior.
pub fn render_mixdown_interleaved(
    timeline: &TimelineState,
    opts: MixdownOptions,
) -> Result<(u32, u16, f64, Vec<f32>), String> {
    render_mixdown_internal(timeline, opts, None)
}

/// Renders from host PCM; a missing source, bad PCM or processor failure is an error, never a
/// file fallback.
pub fn render_mixdown_with_pcm(
    timeline: &TimelineState,
    opts: MixdownOptions,
    sources: &HashMap<String, MixdownPcm>,
) -> Result<(u32, u16, f64, Vec<f32>), String> {
    render_mixdown_internal(timeline, opts, Some(sources))
}

/// Takes a sub-slice from an interleaved buffer by source frame number. Shared by the host
/// entry ([`MixdownPcm`]) and the file entry: out of range is always an error, never clamped.
fn window_slice(
    samples: &[f32],
    channels: usize,
    window: std::ops::Range<usize>,
    start: usize,
    end: usize,
) -> Result<&[f32], String> {
    if channels == 0 {
        return Err("invalid host PCM channels".into());
    }
    if start >= end {
        return Err(format!("empty host PCM read [{start}, {end})"));
    }
    if start < window.start || end > window.end {
        return Err(format!(
            "host PCM window does not cover [{start}, {end}): have [{}, {})",
            window.start, window.end
        ));
    }
    Ok(&samples[(start - window.start) * channels..(end - window.start) * channels])
}

/// A source as the kernel sees it: interleaved samples plus their position in the media frame
/// domain. Host and file entries converge here, so slicing, wrapping and duration each have one
/// criterion.
struct SourceWindow {
    sample_rate: u32,
    channels: usize,
    total_frames: usize,
    origin_frame: usize,
    samples: Arc<Vec<f32>>,
}

impl SourceWindow {
    fn from_host(source: &MixdownPcm) -> Self {
        Self {
            sample_rate: source.sample_rate,
            channels: usize::from(source.channels),
            total_frames: source.total_frames,
            origin_frame: source.origin_frame,
            samples: Arc::clone(&source.samples),
        }
    }

    /// Whole media (file entry: the decoded result is everything).
    fn whole(sample_rate: u32, channels: u16, samples: Arc<Vec<f32>>) -> Self {
        let channels = usize::from(channels.max(1));
        let total_frames = samples.len() / channels;
        Self {
            sample_rate,
            channels,
            total_frames,
            origin_frame: 0,
            samples,
        }
    }

    fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1)
    }

    /// Whether this buffer is the whole media (the only input shape loop wrapping accepts).
    fn covers_whole_media(&self) -> bool {
        self.origin_frame == 0 && self.frames() == self.total_frames
    }

    fn slice(&self, want: std::ops::Range<usize>) -> Result<&[f32], String> {
        window_slice(
            &self.samples,
            self.channels,
            self.origin_frame..self.origin_frame + self.frames(),
            want.start,
            want.end,
        )
    }
}

/// Validates the host audio boundary: no zero-channel division, partial frames or non-finite
/// samples reach native DSP.
fn validate_host_pcm(source: &MixdownPcm) -> Result<(), String> {
    if source.sample_rate == 0 || source.sample_rate > i32::MAX as u32 {
        return Err("invalid host PCM sample rate".into());
    }
    if !(1..=2).contains(&source.channels) {
        return Err("invalid host PCM channels".into());
    }
    let channels = usize::from(source.channels);
    // "At least two frames" applies to the media, not the window: a 1-frame source is
    // meaningless (resampling and fades need two), but a 1-frame window is legal.
    if source.total_frames < 2 {
        return Err("invalid host PCM length".into());
    }
    if !source.samples.len().is_multiple_of(channels) || source.frames() == 0 {
        return Err("invalid host PCM window length".into());
    }
    if source.origin_frame.saturating_add(source.frames()) > source.total_frames {
        return Err("host PCM window exceeds the media".into());
    }
    if source.samples.iter().any(|sample| !sample.is_finite()) {
        return Err("invalid host PCM non-finite sample".into());
    }
    Ok(())
}

/// Feeds an f32 slice into the hash as one block of raw bits (per-sample updates cost ~3e7 calls
/// on long material). SAFETY: `[f32]` has no padding, so reinterpreting it as `[u8]` is always
/// valid, equivalent to `bytemuck::cast_slice`.
fn hash_f32_slice(hash: &mut blake3::Hasher, samples: &[f32]) {
    if samples.is_empty() {
        return;
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(
            samples.as_ptr().cast::<u8>(),
            std::mem::size_of_val(samples),
        )
    };
    hash.update(bytes);
}

/// Source identity hash: content generation + geometry, not which window was fetched. The id is
/// mixed in too, so identical copies stay distinguishable (see docs page).
fn host_pcm_hash(
    id: &str,
    identity: &SourceIdentity,
    sample_rate: u32,
    channels: usize,
    total_frames: usize,
) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"host-pcm-v2");
    hasher.update(id.as_bytes());
    hasher.update(&identity.version.to_le_bytes());
    hasher.update(&identity.stamp.to_le_bytes());
    hasher.update(&sample_rate.to_le_bytes());
    hasher.update(&(channels as u16).to_le_bytes());
    hasher.update(&(total_frames as u64).to_le_bytes());
    hasher.finalize()
}

/// Concurrent ARA renderers with the same real DSP source content share one flight; it neither
/// serializes the project nor holds the document lock.
fn host_processor_flight(content: blake3::Hash) -> Arc<Mutex<()>> {
    static FLIGHTS: OnceLock<Mutex<HashMap<blake3::Hash, Weak<Mutex<()>>>>> = OnceLock::new();
    let mut flights = FLIGHTS.get_or_init(Default::default).lock_or_recover();
    flights.retain(|_, flight| flight.strong_count() > 0);
    if let Some(flight) = flights.get(&content).and_then(Weak::upgrade) {
        return flight;
    }
    let flight = Arc::new(Mutex::new(()));
    flights.insert(content, Arc::downgrade(&flight));
    flight
}
/// Waiting happens only in the worker; cancel waits at most one 2 ms round, not for another
/// neural task to finish.
fn lock_host_processor_flight<'a>(
    flight: &'a Arc<Mutex<()>>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<std::sync::MutexGuard<'a, ()>, String> {
    loop {
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire)) {
            return Err("export_cancelled".into());
        }
        match flight.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err("host processor flight poisoned".into())
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(2))
            }
        }
    }
}

/// Host DSP consumes the parameter curves directly, bypassing the file analysis cache that
/// depends on the source path.
///
/// Curve index domain: all samples are read with `values[0]` = frame 0 of this clip's curve, and
/// `clip.start_sec` is the zero point of that domain on both paths (App/export: absolute project
/// array; ARA: clip-local array with `clip.start_sec` = 0). So no extra zero point belongs here
/// (the real offset bug was on the projection side, see `CurveDomain` in `parameter_atlas.rs`).
fn apply_host_pitch_edit(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
    seg_start_sec: f64,
    sample_rate: u32,
    channels: u16,
    source_hash: blake3::Hash,
    pcm_stereo: &mut Vec<f32>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<bool, String> {
    let Some(root) = timeline.resolve_root_track_id(&clip.track_id) else {
        return Ok(false);
    };
    let Some(track) = timeline.tracks.iter().find(|track| track.id == root) else {
        return Ok(false);
    };
    let Some(entry) = timeline.params_by_root_track.get(&root) else {
        return Ok(false);
    };
    // Manual curves stay effective with compose off; one render gate shared with the original GUI.
    if !crate::pitch_editing::does_clip_need_processor_render(timeline, clip, clip.start_sec) {
        return Ok(false);
    }

    let fp = entry.frame_period_ms.max(0.1);
    // -- Curve index domain: `values[0]` = frame 0 of this clip's curve --
    // See the function doc: the convention holds on both paths, so every sample point uses
    // `clip.start_sec + frame index`. The original formulas are kept on purpose.
    // -- Source F0: content-addressed per-clip analysis first, project-domain curve as fallback --
    // `entry.pitch_orig` is a project-domain array invalidated by any host edit (split / move /
    // trim) and cleared by the plugin on model updates; sampling the cleared array gives a
    // non-empty all-zero curve that bypasses the vocoder `is_empty` guard and renders silence.
    // The per-clip content cache (`pitch_clip::get_clip_pitch_midi_global`) is keyed by source
    // path + file signature + frame period and survives such edits (see docs page).
    let mut clip_midi: Vec<f32> = crate::pitch_editing::build_clip_input_pitch_curve(
        timeline,
        clip,
        clip.start_sec,
        fp,
        (clip.playback_rate as f64).max(1e-6),
        false,
    )
    .unwrap_or_default();
    // Fallback: when the content cache is not built yet, use the project-domain source; it still
    // has to pass the renderability guard below.
    if !crate::renderer::pitch_curve_is_renderable(&clip_midi) {
        let frame_count = (clip.length_sec * 1000.0 / fp).ceil() as usize + 1;
        let fallback: Vec<f32> = (0..frame_count)
            .map(|i| {
                // The fallback curve is built per frame i of this clip, in the same domain as
                // `pitch_edit` below (ARA: clip-local frame number; App: absolute project time).
                sample_automation_curve_at_sec(
                    Some(&entry.pitch_orig),
                    clip.start_sec + i as f64 * fp / 1000.0,
                    fp,
                    0.0,
                )
            })
            .collect();
        if crate::renderer::pitch_curve_is_renderable(&fallback) {
            clip_midi = fallback;
        }
    }
    let pitch_pending = entry.pitch_edit_user_modified || entry.has_pitch_adjustment_active;
    if !crate::renderer::pitch_curve_is_renderable(&clip_midi) {
        // Pitch synthesis needed but no usable F0: skip this render and let a re-render after
        // analysis fill it in; an all-zero F0 in the vocoder gives silence / pure breath.
        if pitch_pending {
            // One-shot diagnostic: print the key itself (a readable string, see `clip_pitch_key`)
            // so "why no hit" becomes a string comparison; at most three lines per process.
            static F0_KEY_READOUTS: std::sync::atomic::AtomicUsize =
                std::sync::atomic::AtomicUsize::new(0);
            if F0_KEY_READOUTS.fetch_add(1, std::sync::atomic::Ordering::AcqRel) < 3 {
                let token = clip
                    .resolved_content_identity()
                    .map(|identity| identity.token().to_owned())
                    .unwrap_or_else(|| "<none>".to_string());
                let key = crate::pitch_clip::clip_pitch_cache_key(clip, fp)
                    .unwrap_or_else(|| "<no-key>".to_string());
                let cached = crate::pitch_clip::clip_pitch_cache_contains(&key);
                crate::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.render.f0-key",
                    format_args!(
                        "[pitch:f0-key] clip={} token={} key={} cached={} fp={}",
                        clip.id, token, key, cached, fp
                    ),
                );
            }
            crate::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.render.f0-unavailable",
                format_args!(
                    "[ara] clip {} has a pitch edit but no usable source F0 \
                     (f0={}, orig={}, edit={}); skipping synthesis this round and passing \
                     the host PCM through",
                    clip.id,
                    clip_midi.len(),
                    entry.pitch_orig.len(),
                    entry.pitch_edit.len(),
                ),
            );
            return Ok(false);
        }
        // Effect-only paths (breath / tension / formant) do not need F0: keep the empty curve so
        // the vocoder skips excitation and effects still apply (`chain` branches on
        // `pitch_curve_is_renderable`; an empty curve means "no excitation").
    }
    let mut pitch_edit = entry.pitch_edit.clone();
    // Reuses the sub-track pitch-offset algorithm; `offsets[k]` is the offset of frame k of this
    // clip. It counts from the clip's frame 0 while `pitch_edit` counts from the curve's frame 0,
    // so offsets are shifted by `clip.start_sec` onto curve frame numbers (ARA: start 0, equal;
    // App/export: absolute). Without the shift App offsets lead by `clip.start_sec`; with it on
    // ARA they would lag by one split point.
    // Deliberately not reading `ExportPitchOffsetFrames::voiced` nor calling
    // `compute_clip_take_pitch_offsets`: the renderer treats "no F0 in this frame" as no
    // transform (the `value > 0.0` filter below); the export-side fill exists to keep host
    // control signals continuous, and moving it here would change what the plugin itself hears.
    if let Some(offsets) = crate::pitch_editing::compute_clip_export_pitch_offsets(timeline, clip) {
        // Must use the same start formula as `compute_clip_export_pitch_offsets` (project frame
        // `round(start) + local`); two separate roundings (this was `floor`) pair one frame's
        // baseline with another frame's offset, giving a value that is nobody's target.
        let origin = crate::frame_grid::frame_at_time(clip.start_sec, fp);
        for (local, offset) in offsets.offsets.iter().enumerate() {
            let frame = origin + local;
            // Skip out-of-range frames: falling back to 0.0 when `pitch_orig` is out of range
            // would make the target a bare offset (+2 semitones = MIDI 2, ~2.9 Hz), still positive
            // and renderable, so the vocoder would emit ultra-low-frequency noise. Frames the curve
            // does not cover have no offset basis; keep the original pitch_edit value.
            let Some(orig) = entry.pitch_orig.get(frame) else {
                continue;
            };
            if let Some(target) = pitch_edit.get_mut(frame).filter(|value| **value > 0.0) {
                *target = *orig + offset;
            }
        }
    }
    let segment_end_sec = seg_start_sec + pcm_stereo.len() as f64 / (2.0 * sample_rate as f64);
    let extra_params = clip.extra_params.as_ref().unwrap_or(&entry.extra_params);
    let mut extra_curves = clip
        .extra_curves
        .as_ref()
        .unwrap_or(&entry.extra_curves)
        .clone();
    if let Some(curve) = crate::pitch_editing::build_clip_effective_formant_shift_curve(
        timeline,
        clip,
        entry,
        entry.pitch_edit.len().max(1),
    ) {
        extra_curves.insert("formant_shift_cents".into(), curve);
    }
    let extra_curves = crate::pitch_editing::gate_hifigan_effect_curves(
        &extra_curves,
        extra_params,
        track.compose_enabled,
    );
    let pitch_changed = (0..pcm_stereo.len() / 2)
        .step_by((sample_rate as usize / 1000).max(1))
        .any(|i| {
            // Absolute seconds are right here: the curve zero is `values[0]` on both paths
            // (App/export: absolute project domain; ARA: clip-local array, `clip.start_sec` = 0),
            // and `seg_start_sec` is already in that domain, so "segment start + in-segment
            // seconds" is the sampling time.
            let time = seg_start_sec + i as f64 / sample_rate as f64;
            let edit = sample_automation_curve_at_sec(Some(&pitch_edit), time, fp, 0.0);
            let orig = sample_automation_curve_at_sec(Some(&entry.pitch_orig), time, fp, 0.0);
            edit > 0.0 && (edit - orig).abs() > 1e-3
        });
    let effects_active = extra_curves.iter().any(|(name, curve)| {
        matches!(
            name.as_str(),
            "formant_shift_cents" | "hifigan_tension" | "hifigan_growl"
        ) && curve.iter().any(|v| v.abs() > 1e-3)
    }) || crate::pitch_editing::clip_breath_active(timeline, clip);
    let handles_stretch = crate::pitch_editing::processor_should_handle_stretch(timeline, clip);
    let rate = if handles_stretch {
        clip.playback_rate as f64
    } else {
        1.0
    };
    if !pitch_changed && !effects_active && (rate - 1.0).abs() <= 1e-6 {
        return Ok(false);
    }
    let kind = crate::state::SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo);
    let processor = crate::renderer::get_processor(kind);
    if !crate::renderer::get_renderer(kind).is_available() || !processor.is_available() {
        return Err("host pitch processor unavailable".into());
    }

    // Internal caches have branches indexed by clip_id without the source waveform, so the key
    // mixes in both "which source" (`host_pcm_hash`, independent of the window) and the actual
    // DSP input (`pcm_stereo`, the window the processor really sees), hashed here sample by sample.
    let mut hasher = blake3::Hasher::new();
    hasher.update(source_hash.as_bytes());
    hash_f32_slice(&mut hasher, pcm_stereo);
    let hash = hasher.finalize();
    let flight = host_processor_flight(hash);
    let _flight = lock_host_processor_flight(&flight, cancel)?;
    // The actual mono/stereo DSP content already includes trim/source version; identical input
    // from different host regions should share the processor cache.
    let processor_id = format!("host-pcm:{}", hash.to_hex());
    let fingerprint = u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap());
    let fanout =
        crate::channel_mode::effective_channels(channels, clip.take_channel_mode()) as usize;
    let frames = pcm_stereo.len() / 2;
    let out_frames = (frames as f64 / rate).round().max(2.0) as usize;
    let mut outputs = Vec::with_capacity(fanout);
    for channel in 0..fanout {
        let mono: Vec<f32> = pcm_stereo
            .iter()
            .skip(channel)
            .step_by(2)
            .copied()
            .collect();
        let ctx = crate::renderer::ClipProcessContext {
            mono_pcm: &mono,
            channel_index: channel as u16,
            sample_rate,
            source_fingerprint: Some(fingerprint),
            // Pass `clip.start_sec`: the vocoder's two f0 callbacks (`clip_midi_at_time`,
            // `edit_midi_at_time_or_none`) assume different domains, so `clip_start_sec` must be
            // the zero of this curve, which it is on both the ARA and the App path.
            clip_start_sec: clip.start_sec,
            seg_start_sec,
            seg_end_sec: if handles_stretch {
                seg_start_sec + out_frames as f64 / sample_rate as f64
            } else {
                segment_end_sec
            },
            frame_period_ms: fp,
            pitch_edit: &pitch_edit,
            clip_midi: &clip_midi,
            playback_rate: rate,
            out_frames,
            clip_id: &processor_id,
            extra_curves: &extra_curves,
            extra_params,
        };
        let persistent = if kind == crate::state::SynthPipelineKind::NsfHifiganOnnx {
            let vocoder = crate::nsf_hifigan_onnx::cache_identity()?;
            let separator =
                if crate::pitch_editing::extra_param_enabled(extra_params, "breath_enabled") {
                    Some(crate::hnsep_onnx::cache_identity()?)
                } else {
                    None
                };
            Some(crate::host_pcm_cache::key(
                &ctx,
                &vocoder,
                separator.as_deref(),
            ))
        } else {
            None
        };
        let cached =
            persistent.and_then(|key| crate::host_pcm_cache::load(key, sample_rate, out_frames));
        let hit = cached.is_some();
        let output = if let Some(cached) = cached {
            cached
        } else {
            processor.process(&ctx)?
        };
        if output.len() != out_frames || output.iter().any(|v| !v.is_finite()) {
            return Err("invalid host pitch processor output".into());
        }
        if !hit && !cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire)) {
            if let Some(key) = persistent {
                crate::host_pcm_cache::store(key, sample_rate, &output);
            }
        }
        outputs.push(output);
    }
    *pcm_stereo = (0..out_frames)
        .flat_map(|i| [outputs[0][i], outputs[fanout.saturating_sub(1)][i]])
        .collect();
    Ok(true)
}

/// Byte budget of `decoded_sources`, same order as the chunk cache (`renderer/hifigan.rs`).
/// Beyond it new shared sources fall back to use-and-discard; existing entries are not evicted.
const DECODE_CACHE_BUDGET_BYTES: usize = 128 * 1024 * 1024;

/// Normalizes the decode-cache key. Folded only on Windows, where the file systems are
/// case-insensitive and both separators are equivalent; Unix is case-sensitive, so folding
/// there would merge two different files.
#[cfg(windows)]
fn decode_cache_key(path: &str) -> String {
    path.replace('/', "\\").to_ascii_lowercase()
}

#[cfg(not(windows))]
fn decode_cache_key(path: &str) -> String {
    path.to_string()
}

/// Mix segment buffer: owned PCM or a shared cache entry. A `formant_cache` hit returns an
/// `Arc<Vec<f32>>` that read-only paths share without a deep copy; `into_owned()` materializes
/// only when mutation is needed (pitch edit, breath mix-in).
enum SegmentBuf {
    Owned(Vec<f32>),
    Shared(Arc<Vec<f32>>),
}

impl SegmentBuf {
    fn as_slice(&self) -> &[f32] {
        match self {
            SegmentBuf::Owned(v) => v,
            SegmentBuf::Shared(a) => a,
        }
    }

    fn len(&self) -> usize {
        self.as_slice().len()
    }

    /// Mutable access: a shared entry is materialized into owned first. In-place edits would
    /// poison the formant cache entry sharing the buffer; only a successful `try_unwrap`
    /// (cache evicted, sole owner) may edit without copying.
    fn as_mut(&mut self) -> &mut Vec<f32> {
        match self {
            SegmentBuf::Owned(v) => v,
            SegmentBuf::Shared(a) => {
                let owned =
                    Arc::try_unwrap(std::mem::take(a)).unwrap_or_else(|a| a.as_ref().clone());
                *self = SegmentBuf::Owned(owned);
                match self {
                    SegmentBuf::Owned(v) => v,
                    SegmentBuf::Shared(_) => unreachable!("just materialized above"),
                }
            }
        }
    }

    /// Materializes into owned: zero-copy for a sole owner, deep copy otherwise.
    fn into_owned(self) -> Vec<f32> {
        match self {
            SegmentBuf::Owned(v) => v,
            SegmentBuf::Shared(a) => Arc::try_unwrap(a).unwrap_or_else(|a| a.as_ref().clone()),
        }
    }

    /// For render-cache backfill: a shared buffer clones the Arc instead of copying the PCM.
    fn to_shared(&self) -> Arc<Vec<f32>> {
        match self {
            SegmentBuf::Owned(v) => Arc::new(v.clone()),
            SegmentBuf::Shared(a) => Arc::clone(a),
        }
    }
}

fn render_mixdown_internal(
    timeline: &TimelineState,
    opts: MixdownOptions,
    sources: Option<&HashMap<String, MixdownPcm>>,
) -> Result<(u32, u16, f64, Vec<f32>), String> {
    if mixdown_cancelled(&opts) {
        return Err("export_cancelled".to_string());
    }

    let debug = crate::log_policy::probes_enabled();

    let mut clips_considered: u32 = 0;
    let mut clips_decoded: u32 = 0;
    let mut clips_mixed: u32 = 0;
    // Whole-clip render-cache reuse/backfill counters (diagnostic logs only).
    let mut clips_cache_reused: u32 = 0;
    let mut clips_cache_stored: u32 = 0;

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

    // Mix-phase progress (`0..1` mix ratio; mapping to overall progress is the caller's job).
    let mix_progress = MixdownProgress::new(timeline.clips.len(), opts.progress.as_ref());

    // Scale signature (part of the render cache key): computed once per export (it walks the
    // Tempo Map), same as in `collect_clips_needing_render`.
    let scale_signature = timeline.render_scale_signature();
    let mut host_hashes = HashMap::new();

    // Decode each path once: in the standalone file entry (`sources: None`) one source file is
    // often used by several clips. Only paths referenced >= 2 times are cached, because cached
    // PCM lives until the end of the mix (peak = sum of shared files, see `audio_utils`: 1 h
    // stereo ~ 1.27 GB), capped at 128 MiB ([`DECODE_CACHE_BUDGET_BYTES`]); single-use files
    // stay use-and-discard. The cache is scoped to this mix, and failures (with error text) are
    // cached too. The reference count must count only clips that really decode, matching the
    // skip conditions of the main loop one by one (muted, silent track, zero gain, invalid
    // length, outside the render window); change both sides together.
    let path_refcounts: HashMap<String, usize> = if sources.is_none() {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for clip in &timeline.clips {
            let Some(path) = clip.source_path.as_ref() else {
                continue;
            };
            if clip.muted || !audible_tracks.contains(&clip.track_id) {
                continue;
            }
            let (track_gain_value, _tmuted, _solo_ok) = track_gain
                .get(&clip.track_id)
                .cloned()
                .unwrap_or((1.0, false, true));
            if clip.render_gain(opts.gain_scope) * track_gain_value == 0.0 {
                continue;
            }
            let clip_timeline_len_sec = clip.length_sec.max(0.0);
            if !(clip_timeline_len_sec.is_finite() && clip_timeline_len_sec > 0.0) {
                continue;
            }
            let clip_start_sec = clip.start_sec.max(0.0);
            let clip_end_sec = clip_start_sec + clip_timeline_len_sec;
            if clip_end_sec <= start_sec || clip_start_sec >= end_sec {
                continue;
            }
            *counts.entry(decode_cache_key(path)).or_insert(0) += 1;
        }
        counts
    } else {
        HashMap::new()
    };
    let mut decoded_sources: HashMap<String, Result<(u32, u16, Arc<Vec<f32>>), String>> =
        HashMap::new();
    // Bytes currently held by the cache (successful entries only); budget exhaustion is
    // reported once.
    let mut decode_cached_bytes: usize = 0;
    let mut decode_budget_logged = false;

    for (clip_index, clip) in timeline.clips.iter().enumerate() {
        // Report at the start of the iteration (= the first `clip_index` are done), before any
        // `continue`, so skipped clips do not drop a beat.
        mix_progress.begin_clip(clip_index);

        if mixdown_cancelled(&opts) {
            return Err("export_cancelled".to_string());
        }

        if clip.muted {
            continue;
        }
        if !audible_tracks.contains(&clip.track_id) {
            continue;
        }
        let Some(source_path) = clip.source_path.as_ref() else {
            continue;
        };

        clips_considered = clips_considered.saturating_add(1);

        let (track_gain_value, _tmuted, _solo_ok) = track_gain
            .get(&clip.track_id)
            .cloned()
            .unwrap_or((1.0, false, true));
        // item x take: AppOwned counts both layers; HostOwned stays dry (1.0). A negative gain
        // is a phase inversion, not silence: only skip a true 0.
        let gain = clip.render_gain(opts.gain_scope) * track_gain_value;
        if gain == 0.0 {
            continue;
        }

        // Timeline placement.
        let clip_start_sec = clip.start_sec.max(0.0);
        let clip_timeline_len_sec = clip.length_sec.max(0.0);
        if !(clip_timeline_len_sec.is_finite() && clip_timeline_len_sec > 0.0) {
            continue;
        }
        let clip_end_sec = clip_start_sec + clip_timeline_len_sec;
        // Local total frames of the clip (timeline length x output rate), defined early: the
        // fade/range geometry and the cache reuse gate below must use the same value.
        let clip_total_frames = (clip_timeline_len_sec * out_rate as f64).round().max(1.0) as usize;

        // Check overlap with requested render window.
        if clip_end_sec <= start_sec || clip_start_sec >= end_sec {
            continue;
        }

        let playback_rate = clip.playback_rate as f64;
        let playback_rate = if playback_rate.is_finite() && playback_rate > 0.0 {
            playback_rate
        } else {
            1.0
        };

        // A host identity is never a file path; only the standalone file entry may skip a clip
        // after a decode failure.
        let source: SourceWindow = match sources {
            Some(sources) => {
                let source = sources
                    .get(source_path)
                    .ok_or_else(|| format!("missing host PCM: {source_path}"))?;
                validate_host_pcm(source)?;
                let window = SourceWindow::from_host(source);
                // Identity is mixed once: one source may be used by N clips and the identity is
                // independent of the window (id + generation + geometry, see `SourceIdentity`).
                host_hashes.entry(source_path).or_insert_with(|| {
                    host_pcm_hash(
                        source_path,
                        &source.identity,
                        window.sample_rate,
                        window.channels,
                        window.total_frames,
                    )
                });
                window
            }
            None => {
                // Once per clip, so rate-limit: one bad source could log dozens of lines even
                // behind the `debug` gate; limited, a systematic defect stays visible (with
                // counts).
                let log_decode_failure = |error: &str| {
                    if debug {
                        crate::log_limiter::emit_limited_key(
                            log::Level::Error,
                            "mixdown.decode-failed",
                            format_args!(
                                "mixdown: decode failed; clip_id={} track_id={} path={} err={}",
                                clip.id, clip.track_id, source_path, error
                            ),
                        );
                    }
                };
                let cache_key = decode_cache_key(source_path);
                let shared = path_refcounts
                    .get(&cache_key)
                    .is_some_and(|count| *count >= 2);
                if shared {
                    // Cached: use it; otherwise decode, then keep it within
                    // [`DECODE_CACHE_BUDGET_BYTES`] (beyond it: use-and-discard, no eviction).
                    // Failures are one line of text and always cached.
                    let entry = match decoded_sources.get(&cache_key) {
                        Some(entry) => entry.clone(),
                        None => {
                            let decoded = crate::audio_utils::decode_audio_f32_interleaved(
                                Path::new(source_path),
                            )
                            .map(|(rate, channels, pcm)| (rate, channels, Arc::new(pcm)));
                            let fits_budget = match &decoded {
                                Ok((_, _, pcm)) => {
                                    decode_cached_bytes + pcm.len() * 4 <= DECODE_CACHE_BUDGET_BYTES
                                }
                                Err(_) => true,
                            };
                            if fits_budget {
                                if let Ok((_, _, pcm)) = &decoded {
                                    decode_cached_bytes += pcm.len() * 4;
                                }
                                decoded_sources.insert(cache_key.clone(), decoded.clone());
                            } else if !decode_budget_logged {
                                decode_budget_logged = true;
                                // Rate-limit inside the per-clip loop: `decode_budget_logged` only
                                // guarantees once per round and a round reruns on every edit; the
                                // limit reduces it to once per 10 s without losing the reading.
                                crate::log_limiter::emit_limited_key(
                                    log::Level::Debug,
                                    "mixdown.decode-budget",
                                    format_args!(
                                        "mixdown: decode cache budget ({} MiB) reached; \
                                         further shared sources decode per use",
                                        DECODE_CACHE_BUDGET_BYTES / (1024 * 1024)
                                    ),
                                );
                            }
                            decoded
                        }
                    };
                    match entry {
                        Ok((rate, channels, pcm)) => {
                            SourceWindow::whole(rate, channels, Arc::clone(&pcm))
                        }
                        Err(error) => {
                            log_decode_failure(error.as_str());
                            continue;
                        }
                    }
                } else {
                    match crate::audio_utils::decode_audio_f32_interleaved(Path::new(source_path)) {
                        Ok((rate, channels, pcm)) => {
                            SourceWindow::whole(rate, channels, Arc::new(pcm))
                        }
                        Err(error) => {
                            log_decode_failure(&error);
                            continue;
                        }
                    }
                }
            }
        };

        clips_decoded = clips_decoded.saturating_add(1);

        let in_rate = source.sample_rate;
        let in_channels = source.channels as u16;
        let in_channels_usize = source.channels;
        // Media total frames come from the window, not the buffer length (see `MixdownPcm`).
        let in_frames = source.total_frames;
        if in_frames < 2 {
            continue;
        }

        // Source trimming is expressed in source-domain absolute seconds.
        // Non-Loop uses the consumption-window model (clip_playback_window_sec): forward
        // win = [ss, ss+len*r), reverse win = [se-len*r, se). Parts outside [0, D) render silent:
        // forward ss<0 / reverse se>D => leading silence. Direction matters: reverse ss<0 is tail
        // silence (the slice just gets shorter) and must never trigger leading silence, or the
        // content shifts later and audible parts are swallowed.
        let loop_mode = clip.loop_enabled;

        let total_sec = match media_duration_sec(in_rate, in_channels, in_frames) {
            Some(v) => v,
            None => continue,
        };
        if !(total_sec.is_finite() && total_sec > 0.0) {
            continue;
        }

        let (win_start_sec, win_end_sec) = crate::state::clip_playback_window_sec(clip);
        // clip_leading_silence_sec returns timeline seconds (already divided by playback_rate),
        // same source as the engine snapshot's pre_silence_sec; do not divide again.
        let pre_silence_sec = crate::state::clip_leading_silence_sec(clip, Some(total_sec));

        let slice_start_sec = win_start_sec.max(0.0);

        // -- segment building --
        // `clip_source_read` decides which part is read (same function the caller uses to fetch
        // the window); non-Loop slices by consumption window, Loop wraps modulo the whole file.
        let (loop_seg_local_start_sec, loop_advanced_anchor, loop_out_source_frames) = if loop_mode
        {
            clip_loop_tile(clip, in_rate, in_frames, (start_sec, end_sec))
        } else {
            (0.0, 0, 0usize)
        };
        let segment: Vec<f32> =
            match clip_source_read(clip, in_rate, in_frames, (start_sec, end_sec)) {
                SourceRead::None => continue,
                SourceRead::WholeMedia => {
                    // Loop wrapping: the frame set is not one interval, so take the whole media.
                    if !source.covers_whole_media() {
                        return Err(format!(
                        "host PCM window does not cover loop wrap: have [{}, {}) of {in_frames}",
                        source.origin_frame,
                        source.origin_frame + source.frames()
                    ));
                    }
                    build_loop_tiled_segment(
                        &source.samples,
                        in_channels_usize,
                        loop_advanced_anchor,
                        clip.reversed,
                        loop_out_source_frames,
                    )
                }
                SourceRead::Frames(range) => {
                    let slice = source.slice(range.clone())?;
                    if loop_mode {
                        // No wrapping inside the interval (`clip_source_read` only returns one when
                        // the media boundary is not crossed), so the anchor is relative to the
                        // interval: forward from its head, reverse from its tail.
                        let anchor = if clip.reversed { range.len() as i64 } else { 0 };
                        build_loop_tiled_segment(
                            slice,
                            in_channels_usize,
                            anchor,
                            clip.reversed,
                            loop_out_source_frames,
                        )
                    } else {
                        // Non-Loop: slice by consumption window, clamped to the media; the
                        // out-of-domain part is expressed as leading/tail silence.
                        slice.to_vec()
                    }
                }
            };

        let mut segment =
            linear_resample_interleaved(&segment, in_channels_usize, in_rate, out_rate);

        // Loop reverse direction is already in the wrap indices; no overall reversal.
        if !loop_mode && clip.reversed {
            reverse_interleaved_frames(&mut segment, in_channels_usize);
        }

        // Channel conditioning (the only implementation of take-level channel_mode, see
        // channel_mode::condition_take_channels): mono is duplicated to stereo, stereo is
        // picked/swapped/downmixed per mode; output is always interleaved stereo.
        let segment = crate::channel_mode::condition_take_channels(
            &segment,
            in_channels,
            clip.take_channel_mode(),
        );
        let mut segment = SegmentBuf::Owned(segment);

        if let Some(params) = clip
            .formant_morph
            .as_ref()
            .filter(|params| params.enabled && sources.is_some())
        {
            segment = SegmentBuf::Owned(crate::formant_morph::apply_formant_morph_interleaved(
                segment.as_slice(),
                out_rate,
                2,
                params,
            )?);
        }
        if let Some(params) = clip
            .formant_morph
            .as_ref()
            .filter(|params| params.enabled && sources.is_none())
        {
            // The Loop key must encode the tiled interval actually consumed (anchor advance +
            // consumed frames): the segment content varies with the export window, and a fixed
            // [0, total_sec] key would let different windows hit one entry and poison each other
            // (get_or_compute does no length check). Normalized anchor frame + consumed frames
            // (converted to seconds) determine the segment content uniquely.
            let (key_start_sec, key_end_sec) = if loop_mode {
                // Shares the geometry values of the segment building above (loop_advanced_anchor /
                // loop_out_source_frames), so key and segment content correspond exactly.
                let start_frame = loop_advanced_anchor
                    .rem_euclid(((total_sec * in_rate as f64).round() as i64).max(1));
                (
                    start_frame as f64 / in_rate as f64,
                    (start_frame + loop_out_source_frames as i64) as f64 / in_rate as f64,
                )
            } else {
                // Non-Loop: the key encodes the consumption window (forward/reverse both from
                // clip_playback_window_sec, paired with the snapshot realtime-domain lookup key).
                (slice_start_sec, win_end_sec)
            };
            let key = crate::formant_cache::make_formant_cache_key(
                &clip.id,
                Path::new(source_path),
                out_rate,
                key_start_sec,
                key_end_sec,
                clip.reversed && !loop_mode,
                clip.channel_mode,
                // Input here is already channel-conditioned; isolate from the realtime domain (raw
                // stereo + mode applied at mix time) with the preconditioned discriminator.
                true,
                // Offline Loop processes a wrapped tiled segment (from the anchor, clip-consumed
                // length), unlike the realtime domain's whole file in natural order: isolate with
                // the tiled_wrap discriminator so the domains cannot poison each other.
                loop_mode,
                params,
            );
            match crate::formant_cache::get_or_compute_formant_audio(
                key,
                segment.as_slice(),
                out_rate,
                params,
            ) {
                Ok(entry) => {
                    // Shared cache entry, no deep copy: read-only paths use the Arc; into_owned
                    // only when mutation is needed (apply_pitch_edit).
                    segment = SegmentBuf::Shared(Arc::clone(&entry.pcm_stereo));
                }
                Err(err) => {
                    if debug {
                        crate::log_limiter::emit_limited_key(
                            log::Level::Error,
                            "mixdown.formant-morph-failed",
                            format_args!(
                                "mixdown: formant morph failed; clip_id={} path={} err={}",
                                clip.id, source_path, err
                            ),
                        );
                    }
                }
            }
        }

        // Pitch-preserving time-stretch:
        // - playback_rate == 1: keep source window duration as-is.
        // - playback_rate != 1: stretch the trimmed window to (src_len / playback_rate) in
        //   timeline time.
        // A synthesis processor that handles time stretch itself (handles_time_stretch = true,
        // e.g. vslib) skips the external stretch here; it happens inside the processor.
        let processor_handles_stretch =
            crate::pitch_editing::processor_should_handle_stretch(timeline, clip);
        // External SoundTouch stretch runs when: the processor does not stretch internally
        // (!processor_handles_stretch; World/HiFiGAN chains have a TimeStretchStage, vslib
        // stretches natively), or the pitch-edit chain will not run (!opts.apply_pitch_edit), so
        // internal stretching cannot trigger.
        if (playback_rate - 1.0).abs() > 1e-6
            && (!processor_handles_stretch || !opts.apply_pitch_edit)
        {
            let seg_frames_in = segment.len() / 2;
            let target_frames = ((seg_frames_in as f64) / playback_rate).round().max(2.0) as usize;
            segment = SegmentBuf::Owned(time_stretch_interleaved(
                segment.as_slice(),
                2,
                out_rate,
                target_frames,
                opts.stretch,
            ));
        }

        // Loop: whole-file wrapping was done at segment building (build_loop_tiled_segment), so
        // the segment covers the clip's consumption and curves are read by absolute frame.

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
            export_clip_render_cache_key(timeline, clip, out_rate, scale_signature.as_str())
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
            let mut rendered_ok = false;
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
                        clips_cache_reused = clips_cache_reused.saturating_add(1);
                        if let Some(stats) = opts.cache_stats.as_ref() {
                            stats.reused.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }

            if !used_cache {
                let applied = if sources.is_some() {
                    apply_host_pitch_edit(
                        timeline,
                        clip,
                        seg_start_sec,
                        out_rate,
                        in_channels,
                        host_hashes[source_path],
                        &mut seg,
                        opts.cancel_flag.as_deref(),
                    )
                } else {
                    crate::pitch_editing::maybe_apply_pitch_edit_to_clip_segment(
                        timeline,
                        clip,
                        clip_start_sec,
                        seg_start_sec,
                        out_rate,
                        &mut seg,
                    )
                };
                match applied {
                    Ok(true) => rendered_ok = true,
                    Ok(false) => rendered_ok = true,
                    Err(e) => {
                        if sources.is_some() {
                            return Err(e);
                        }
                        // As before: a processor failure does not degrade to unprocessed audio;
                        // log and continue (the clip is not backfilled, see below).
                        //
                        // Rate-limit: this path runs per clip and one bad source can fail every
                        // segment; per-line ERRORs would drown the unique "this synthesis failed"
                        // signal.
                        crate::log_limiter::emit_limited_key(
                            log::Level::Error,
                            "mixdown.pitch-edit-failed",
                            format_args!("[pitch_edit] clip_id={} ERROR: {e}", clip.id),
                        );
                    }
                }
            }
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
                    clips_cache_stored = clips_cache_stored.saturating_add(1);
                    if let Some(stats) = opts.cache_stats.as_ref() {
                        stats.stored.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }

        // Extract the common volume / pan / dyn curves (mirrors snapshot.rs). Every algorithm is
        // applied by this function's mix stage; there is no "baked by the processor" exception.
        let (
            volume_curve,
            volume_curve_frame_period_ms,
            pan_curve,
            pan_curve_frame_period_ms,
            dyn_curve,
            dyn_orig,
            dyn_curve_frame_period_ms,
        ) = timeline
            .resolve_root_track_id(&clip.track_id)
            .and_then(|root| {
                let entry = timeline.params_by_root_track.get(&root)?;
                let volume = crate::pitch_editing::common_volume_curve_for_clip(entry, clip);
                let pan = crate::pitch_editing::common_pan_curve_for_clip(entry, clip);
                let dyn_orig_source = crate::pitch_editing::dyn_orig_curve_for_clip(entry, clip);
                // Same handling as the realtime engine: resolve sentinels, same denominator clamp,
                // one-cell buffer on the last frame (see `resolve_dyn_curves_for_audio`).
                let (dyn_curve, dyn_orig) =
                    match crate::pitch_editing::common_dyn_curve_for_clip(entry, clip) {
                        Some(curve) => {
                            let resolved =
                                crate::renderer::common_params::resolve_dyn_curves_for_audio(
                                    curve,
                                    dyn_orig_source,
                                );
                            let baseline =
                                (!resolved.baseline.is_empty()).then_some(resolved.baseline);
                            (Some(resolved.target), baseline)
                        }
                        None => (None, None),
                    };
                Some((
                    volume,
                    entry.frame_period_ms.max(0.1),
                    pan,
                    entry.frame_period_ms.max(0.1),
                    dyn_curve,
                    dyn_orig,
                    entry.frame_period_ms.max(0.1),
                ))
            })
            .unwrap_or((None, 5.0, None, 5.0, None, None, 5.0));

        // Apply fades and gain (timeline-referenced). Fades are looked up by REAPER shape/curvature
        // (same formula core as the realtime engine and canvas rendering).
        let fade_in_frames = (clip.effective_fade_in_sec().max(0.0) * out_rate as f64)
            .round()
            .max(0.0) as usize;
        let fade_out_frames = (clip.effective_fade_out_sec().max(0.0) * out_rate as f64)
            .round()
            .max(0.0) as usize;
        let fade_in_lut = if fade_in_frames > 0 {
            Some(crate::fade_curves::global_fade_lut(
                clip.fade_in_shape,
                clip.fade_in_dir,
                false,
            ))
        } else {
            None
        };
        let fade_out_lut = if fade_out_frames > 0 {
            Some(crate::fade_curves::global_fade_lut(
                clip.fade_out_shape,
                clip.fade_out_dir,
                true,
            ))
        } else {
            None
        };

        let seg_frames = segment.len() / 2;
        // The mix loop reads `segment` per frame: resolve slice and length first to avoid a match
        // in the hot loop.
        let seg_buf = segment.as_slice();
        let seg_buf_len = seg_buf.len();
        // `clip_total_frames` is defined above (clip geometry); the reuse gate and this must agree.
        let pre_silence_frames = (pre_silence_sec * out_rate as f64).round().max(0.0) as usize;

        // Mix into output, considering overlap window.
        // The audio segment starts after pre_silence_sec (Loop: plus the clip-local offset of the
        // window start; the tiled segment covers only the window intersection) and lasts
        // seg_frames/out_rate.
        let seg_start_sec = clip_start_sec + pre_silence_sec + loop_seg_local_start_sec;
        let seg_end_sec = seg_start_sec + (seg_frames as f64) / out_rate as f64;

        // Loop: the tiled segment covers only [export window intersect clip], so frame offsets in
        // seg are window-relative; fade/volume/pan curves must be evaluated at the clip-local
        // absolute position, or partial exports retrigger fade-in at every window boundary.
        // Non-Loop: the offset is 0.
        let loop_local_offset_frames = if loop_mode {
            ((loop_seg_local_start_sec * out_rate as f64)
                .round()
                .max(0.0)) as usize
        } else {
            0usize
        };

        let clip_window_start = seg_start_sec.max(start_sec);
        let clip_window_end = seg_end_sec.min(end_sec).min(clip_end_sec);
        let window_len_sec = (clip_window_end - clip_window_start).max(0.0);
        if window_len_sec <= 1e-9 {
            continue;
        }

        let out_offset_frames = ((clip_window_start - start_sec) * out_rate as f64)
            .round()
            .max(0.0) as usize;
        let seg_offset_frames = ((clip_window_start - seg_start_sec) * out_rate as f64)
            .round()
            .max(0.0) as usize;
        let frames_to_mix = ((window_len_sec) * out_rate as f64).round().max(0.0) as usize;

        // Clamp the loop bound by the output window only; the segment may be shorter than the clip
        // (deep stretch / window past the source), and out-of-range frames follow fade-out
        // semantics inside the loop. Do not truncate the fade tail at the loop bound (a hard cut
        // before the gain finished).
        let max_frames_to_mix = frames_to_mix.min(out_frames.saturating_sub(out_offset_frames));
        if max_frames_to_mix == 0 {
            continue;
        }

        clips_mixed = clips_mixed.saturating_add(1);

        let has_volume_curve = volume_curve.is_some() && !volume_curve.as_ref().unwrap().is_empty();
        let has_pan_curve = pan_curve.is_some() && !pan_curve.as_ref().unwrap().is_empty();
        let has_dyn_curve = dyn_curve.as_ref().is_some_and(|c| !c.is_empty());
        let has_dyn_orig_curve = dyn_orig.as_ref().is_some_and(|c| !c.is_empty());
        // Fade-out (endpoint locking + shrink on content exhaustion), as in audio_engine/mix.rs:
        // last-frame progress exactly 1 => gain exactly 0 (no e<1 end step); when the segment runs
        // out the fade zone shrinks to [E-N, L] (E = content end) and the last frame decays by
        // the fade gain, avoiding hard-cut clicks.
        let default_zone_start = clip_total_frames.saturating_sub(fade_out_frames);
        // Loop: wrapped tiled content never runs out; no shrinking.
        let content_end_clip = if loop_mode {
            clip_total_frames
        } else {
            (pre_silence_frames
                .saturating_add(loop_local_offset_frames)
                .saturating_add(seg_offset_frames)
                .saturating_add(seg_frames))
            .min(clip_total_frames)
        };
        let fade_zone_start = if content_end_clip < default_zone_start {
            content_end_clip.saturating_sub(fade_out_frames)
        } else {
            default_zone_start
        };
        // Fades are applied through `fade_curves::ClipFade`, bit-identical with the App preview
        // (audio_engine/mix.rs). Per-frame-invariant parameters are built once outside the loop.
        let fade = crate::fade_curves::ClipFade {
            fade_in_frames: fade_in_frames as u64,
            fade_in_lut: fade_in_lut.as_deref().map(Vec::as_slice),
            fade_zone_start: fade_zone_start as u64,
            fade_out_frames: fade_out_frames as u64,
            fade_out_lut: fade_out_lut.as_deref().map(Vec::as_slice),
            clip_total_frames: clip_total_frames as u64,
        };
        let mut last_l: f32 = 0.0;
        let mut last_r: f32 = 0.0;
        let mut has_last: bool = false;
        for f in 0..max_frames_to_mix {
            if f % 4096 == 0 {
                if mixdown_cancelled(&opts) {
                    return Err("export_cancelled".to_string());
                }
                // Reuse the existing 4k-frame checkpoint to report intra-clip progress.
                mix_progress.report_intra(clip_index, f, max_frames_to_mix);
            }
            let oi = (out_offset_frames + f) * 2;
            let si = (seg_offset_frames + f) * 2;

            // Local position inside the CLIP (timeline), used for fades.
            // Loop: add the clip-local offset of the window start (see loop_local_offset_frames).
            let local_in_clip = pre_silence_frames
                .saturating_add(loop_local_offset_frames)
                .saturating_add(seg_offset_frames + f);
            if local_in_clip >= clip_total_frames {
                break;
            }

            let g = gain * fade.gain_at(local_in_clip as u64);
            if g <= 0.0 {
                continue;
            }

            // Content exhausted: with fade active the last frame keeps decaying by the fade gain
            // (smooth ~1 -> 0 from E on); without fade keep the "out of range is silent" semantics.
            let seg_avail = si + 1 < seg_buf_len;
            if !seg_avail {
                if fade_out_frames > 0
                    && local_in_clip >= fade_zone_start
                    && local_in_clip < clip_total_frames
                    && has_last
                {
                    // Only compute when a curve exists.
                    let abs_sec = clip_start_sec + (local_in_clip as f64 / out_rate as f64);
                    let mut final_g = g;
                    if has_volume_curve {
                        let vol = sample_automation_curve_at_sec(
                            volume_curve,
                            abs_sec,
                            volume_curve_frame_period_ms,
                            1.0,
                        );
                        final_g *= vol;
                    }
                    if has_dyn_curve || has_dyn_orig_curve {
                        final_g *= dyn_gain_at_sec(
                            dyn_curve.as_deref(),
                            dyn_orig.as_deref(),
                            abs_sec,
                            dyn_curve_frame_period_ms,
                        );
                    }
                    let pan = if has_pan_curve {
                        sample_automation_curve_at_sec(
                            pan_curve,
                            abs_sec,
                            pan_curve_frame_period_ms,
                            0.0,
                        )
                    } else {
                        0.0
                    }
                    .clamp(-1.0, 1.0);
                    let (left_gain, right_gain) = if pan <= 0.0 {
                        (1.0, 1.0 + pan)
                    } else {
                        (1.0 - pan, 1.0)
                    };
                    mix[oi] += last_l * final_g * left_gain;
                    mix[oi + 1] += last_r * final_g * right_gain;
                }
                continue;
            }
            last_l = seg_buf[si];
            last_r = seg_buf[si + 1];
            has_last = true;

            // Only compute when a curve exists.
            let mut final_g = g;
            let abs_sec = clip_start_sec + (local_in_clip as f64 / out_rate as f64);
            if has_volume_curve {
                let vol = sample_automation_curve_at_sec(
                    volume_curve,
                    abs_sec,
                    volume_curve_frame_period_ms,
                    1.0,
                );
                final_g *= vol;
            }
            if has_dyn_curve || has_dyn_orig_curve {
                final_g *= dyn_gain_at_sec(
                    dyn_curve.as_deref(),
                    dyn_orig.as_deref(),
                    abs_sec,
                    dyn_curve_frame_period_ms,
                );
            }

            let pan = if has_pan_curve {
                sample_automation_curve_at_sec(pan_curve, abs_sec, pan_curve_frame_period_ms, 0.0)
            } else {
                0.0
            }
            .clamp(-1.0, 1.0);
            // Linear balance: center keeps both channel gains at 1, avoiding center attenuation.
            let (left_gain, right_gain) = if pan <= 0.0 {
                (1.0, 1.0 + pan)
            } else {
                (1.0 - pan, 1.0)
            };

            mix[oi] += last_l * final_g * left_gain;
            mix[oi + 1] += last_r * final_g * right_gain;
        }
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
            considered = clips_considered,
            decoded = clips_decoded,
            mixed = clips_mixed,
            cache_reused = clips_cache_reused,
            cache_stored = clips_cache_stored,
        );
        log::trace!(
            "mixdown: rendered window start_sec={:.3} end_sec={:.3} sr={}",
            start_sec,
            end_sec,
            out_rate,
        );
    }

    mix_progress.finish();

    Ok((out_rate, out_channels, duration_sec, mix))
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
