//! Streaming pitch analysis for very long material (sequential decode + fixed-size chunks;
//! working set depends on the chunk length, not on the file length).
//!
//! Design notes: docs/backend/hifishifter-kernel/streaming_pitch.md

use std::path::{Path, PathBuf};

// -- Data source --

/// Abstraction producing source-rate audio blocks sequentially. It lets the chunking logic be
/// unit-tested without a filesystem (test `MemorySource`); production still streams through
/// `media::visit_media_audio_frames`, which never accumulates the whole file.
pub trait SampleSource {
    /// Visits source blocks sequentially. `on_block` gets interleaved samples plus the block's
    /// sample rate and channel count.
    fn for_each_block(
        &mut self,
        on_block: &mut dyn FnMut(&[f32], u32, u16) -> Result<(), String>,
    ) -> Result<(), String>;
}

/// Production path: decodes the media file sequentially.
pub struct MediaFileSource {
    pub path: PathBuf,
}

impl MediaFileSource {
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
        }
    }
}

impl SampleSource for MediaFileSource {
    fn for_each_block(
        &mut self,
        on_block: &mut dyn FnMut(&[f32], u32, u16) -> Result<(), String>,
    ) -> Result<(), String> {
        crate::media::visit_media_audio_frames(&self.path, None, |frame, rate, channels| {
            on_block(frame, rate, channels)
        })
        .map(|_| ())
    }
}

// -- Pitch detector --

/// Per-frame pitch detection. A trait so chunking/stitching can be fully tested without an
/// ONNX model (an autocorrelation-style test detector covers boundary alignment).
pub trait PitchEstimator {
    /// Takes a mono signal at the analysis rate; returns per-analysis-frame f0 (Hz, 0 = silent).
    fn estimate(
        &self,
        mono: &[f32],
        sample_rate: u32,
        frame_period_ms: f64,
    ) -> Result<Vec<f64>, String>;
}

/// Production implementation: the FCPE ONNX model.
pub struct FcpeEstimator;

impl PitchEstimator for FcpeEstimator {
    fn estimate(
        &self,
        mono: &[f32],
        sample_rate: u32,
        frame_period_ms: f64,
    ) -> Result<Vec<f64>, String> {
        crate::fcpe_onnx::infer_f0_hz_f32(
            mono,
            sample_rate,
            frame_period_ms,
            crate::fcpe_onnx::FCPE_F0_MIN_HZ,
            crate::fcpe_onnx::FCPE_F0_MAX_HZ,
        )
    }
}

// -- Chunk parameters --

/// Chunk parameters. Defaults come from the global `pitch_config` values; tests construct
/// small values to cover several chunk boundaries on short signals.
#[derive(Debug, Clone, Copy)]
pub struct Chunking {
    pub chunk_sec: f64,
    pub ctx_sec: f64,
}

impl Chunking {
    pub fn from_config() -> Self {
        let cfg = crate::pitch_config::PitchAnalysisConfig::global();
        Self {
            chunk_sec: cfg.chunk_sec,
            ctx_sec: cfg.chunk_ctx_sec,
        }
    }
}

/// Streaming analysis request.
pub struct StreamParams<'a> {
    pub analysis_rate: u32,
    pub frame_period_ms: f64,
    /// Whether pitch is needed. `false` skips the detector (levels only; the DYN baseline does
    /// not depend on the vocoder).
    pub want_pitch: bool,
    pub chunking: Chunking,
    pub estimator: &'a dyn PitchEstimator,
    /// Checked once per chunk: on a hit, stops at once and sets `StreamedPitch::cancelled`.
    pub cancelled: &'a dyn Fn() -> bool,
}

/// Streaming analysis result.
#[derive(Debug)]
pub struct StreamedPitch {
    /// Per-analysis-frame f0 (Hz, 0 = silent). Empty when `want_pitch == false`.
    pub f0_hz: Vec<f64>,
    /// Per-analysis-frame source level (linear, same frame rate as f0).
    pub level: Vec<f32>,
    /// Cancellation was detected during analysis (the caller should discard the result).
    pub cancelled: bool,
}

// -- Analysis --

/// Source frames per analysis frame (e.g. 44.1 kHz + 5 ms -> 220.5).
fn source_frames_per_analysis_frame(in_rate: u32, frame_period_ms: f64) -> f64 {
    (in_rate.max(1) as f64) * (frame_period_ms.max(0.1) / 1000.0)
}

/// Returns `j * frame_src` for the smallest positive integer `j` making it an integer. This
/// is the alignment step in source-frame coordinates: only slice starts at its multiples land
/// on a global frame-grid boundary.
fn alignment_step(frame_src: f64) -> u64 {
    if !(frame_src.is_finite() && frame_src > 0.0) {
        return 1;
    }
    for j in 1..=8192i64 {
        let v = frame_src * j as f64;
        if (v - v.round()).abs() < 1e-6 {
            return (v.round() as u64).max(1);
        }
    }
    (frame_src.round() as u64).max(1)
}

fn round_up_to_multiple(value: f64, step: u64) -> u64 {
    let step = step.max(1);
    let n = (value / step as f64).ceil().max(1.0);
    let out = n * step as f64;
    if out.is_finite() && out > 0.0 {
        out.round() as u64
    } else {
        step
    }
}

/// One pre-scan pass: mean and peak of the downmixed signal at the source rate. Accumulates
/// two scalars only (costs an extra sequential decode, avoids per-chunk coefficient steps).
fn scan_source_stats<S: SampleSource>(source: &mut S) -> Result<(f64, f64), String> {
    let mut sum = 0.0f64;
    let mut count: u64 = 0;
    let mut peak = 0.0f64;
    let mut channels_seen = 0usize;

    source.for_each_block(&mut |frame: &[f32], _rate: u32, channels: u16| {
        let ch = (channels.max(1)) as usize;
        if channels_seen != 0 && channels_seen != ch {
            // Channel count changed inside the container: stop accumulating.
            return Ok(());
        }
        channels_seen = ch;
        let frames = frame.len() / ch;
        for f in 0..frames {
            let base = f * ch;
            let mut acc = 0.0f32;
            for c in 0..ch {
                acc += frame[base + c];
            }
            let v = (acc / ch as f32) as f64;
            sum += v;
            count += 1;
            let a = v.abs();
            if a.is_finite() && a > peak {
                peak = a;
            }
        }
        Ok(())
    })?;

    if count == 0 {
        return Ok((0.0, 0.0));
    }
    Ok((sum / count as f64, peak))
}

/// Chunked streaming analysis.
pub fn analyze_streaming<S: SampleSource>(
    source: &mut S,
    params: &StreamParams<'_>,
) -> Result<StreamedPitch, String> {
    let fp = params.frame_period_ms.max(0.1);

    let (mean, peak) = scan_source_stats(source)?;
    let max_abs = (peak - mean).abs().max(peak.abs());
    let scale = if max_abs.is_finite() && max_abs > 1.0 {
        (1.0 / max_abs).clamp(0.0, 1.0)
    } else {
        1.0
    };

    let mut analyzer = ChunkAnalyzer {
        analysis_rate: params.analysis_rate.max(1),
        fp,
        mean,
        scale,
        want_pitch: params.want_pitch,
        chunking: params.chunking,
        estimator: params.estimator,
        in_rate: 0,
        in_channels: 0,
        frame_src: 0.0,
        step: 1,
        chunk_src: 1,
        ctx_src: 0,
        frames_per_chunk: 1,
        staged: Vec::new(),
        staged_start: 0,
        next_chunk: 0,
        f0_hz: Vec::new(),
        level: Vec::new(),
        cancelled: false,
    };

    source
        .for_each_block(&mut |frame: &[f32], rate: u32, channels: u16| {
            if analyzer.cancelled {
                return Err(CANCEL_SENTINEL.to_string());
            }
            analyzer.push(frame, rate, channels, params.cancelled)
        })
        .or_else(|e| if e == CANCEL_SENTINEL { Ok(()) } else { Err(e) })?;

    analyzer.finish(params.cancelled);

    Ok(StreamedPitch {
        f0_hz: analyzer.f0_hz,
        level: analyzer.level,
        cancelled: analyzer.cancelled,
    })
}

/// Internal sentinel to stop streaming decode early (never leaks to callers).
const CANCEL_SENTINEL: &str = "__hifi_pitch_stream_cancelled__";

struct ChunkAnalyzer<'a> {
    analysis_rate: u32,
    fp: f64,
    mean: f64,
    scale: f64,
    want_pitch: bool,
    chunking: Chunking,
    estimator: &'a dyn PitchEstimator,

    in_rate: u32,
    in_channels: usize,
    frame_src: f64,
    step: u64,
    /// Source frames advanced per chunk (a multiple of `step`).
    chunk_src: u64,
    /// Source frames of context per side (a multiple of `step`).
    ctx_src: u64,
    /// Analysis frames kept per chunk; derived exactly from `chunk_src / frame_src`.
    frames_per_chunk: usize,

    /// Decoded, not yet consumed source frames (interleaved @ `in_rate`), covering
    /// `[staged_start, staged_start + staged.len()/in_channels)`.
    staged: Vec<f32>,
    staged_start: u64,
    next_chunk: u64,

    f0_hz: Vec<f64>,
    level: Vec<f32>,
    cancelled: bool,
}

impl ChunkAnalyzer<'_> {
    fn staged_frames(&self) -> u64 {
        if self.in_channels == 0 {
            0
        } else {
            (self.staged.len() / self.in_channels) as u64
        }
    }

    fn staged_end(&self) -> u64 {
        self.staged_start + self.staged_frames()
    }

    fn init(&mut self, rate: u32, channels: u16) {
        self.in_rate = rate.max(1);
        self.in_channels = (channels.max(1)) as usize;
        self.frame_src = source_frames_per_analysis_frame(self.in_rate, self.fp);
        self.step = alignment_step(self.frame_src);

        let chunk_frames = ((self.chunking.chunk_sec * 1000.0) / self.fp)
            .round()
            .max(1.0);
        let ctx_frames = ((self.chunking.ctx_sec * 1000.0) / self.fp)
            .round()
            .max(0.0);
        self.chunk_src = round_up_to_multiple(chunk_frames * self.frame_src, self.step);
        self.ctx_src = round_up_to_multiple(ctx_frames * self.frame_src, self.step);
        // `chunk_src` is a multiple of `step`, itself a multiple of `frame_src`, so this
        // division is exact: chunk frame counts match source coordinates without drift.
        self.frames_per_chunk =
            ((self.chunk_src as f64) / self.frame_src).round().max(1.0) as usize;
    }

    fn push(
        &mut self,
        frame: &[f32],
        rate: u32,
        channels: u16,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        if self.in_rate == 0 {
            self.init(rate, channels);
        }
        if rate.max(1) != self.in_rate || (channels.max(1)) as usize != self.in_channels {
            return Err(format!(
                "streaming pitch analysis: source parameters changed mid-stream (rate {rate}, channels {channels}); expected rate {}, channels {}",
                self.in_rate, self.in_channels
            ));
        }

        self.staged.extend_from_slice(frame);

        // Once decoded data covers a chunk's extended window, process it and drop earlier data.
        loop {
            let k = self.next_chunk;
            let want_end = (k + 1)
                .saturating_mul(self.chunk_src)
                .saturating_add(self.ctx_src);
            if self.staged_end() < want_end {
                break;
            }
            if cancelled() {
                self.cancelled = true;
                return Err(CANCEL_SENTINEL.to_string());
            }
            self.process_chunk(k, want_end);
            // The next chunk needs data from `(k+1)*chunk_src - ctx_src` on; drop earlier data.
            let keep_from = (k + 1)
                .saturating_mul(self.chunk_src)
                .saturating_sub(self.ctx_src)
                .max(self.staged_start);
            self.drop_prefix_before(keep_from);
            self.next_chunk = k + 1;
        }
        Ok(())
    }

    fn finish(&mut self, cancelled: &dyn Fn() -> bool) {
        if self.in_rate == 0 {
            return;
        }
        loop {
            let k = self.next_chunk;
            if k.saturating_mul(self.chunk_src) >= self.staged_end() {
                break;
            }
            if cancelled() {
                self.cancelled = true;
                return;
            }
            self.process_chunk(k, self.staged_end());
            self.next_chunk = k + 1;
        }
    }

    fn drop_prefix_before(&mut self, keep_from: u64) {
        if keep_from <= self.staged_start {
            return;
        }
        let drop_frames = (keep_from - self.staged_start).min(self.staged_frames());
        if drop_frames == 0 {
            return;
        }
        let drop_samples = drop_frames as usize * self.in_channels;
        self.staged.drain(..drop_samples);
        self.staged_start += drop_frames;
    }

    /// Processes chunk `k`. `win_end` is the window's right end (normally
    /// `(k+1)*chunk_src + ctx_src`; clipped to the decoded length at the end).
    fn process_chunk(&mut self, k: u64, win_end: u64) {
        let win_start = k
            .saturating_mul(self.chunk_src)
            .saturating_sub(self.ctx_src)
            .max(self.staged_start);
        let win_end = win_end.min(self.staged_end()).max(win_start);
        if win_end <= win_start {
            return;
        }

        let from = ((win_start - self.staged_start) as usize) * self.in_channels;
        let to =
            (((win_end - self.staged_start) as usize) * self.in_channels).min(self.staged.len());
        if to <= from {
            return;
        }

        // Source rate -> analysis rate (same rate: plain copy, no resampling cost).
        let resampled = crate::mixdown::linear_resample_interleaved(
            &self.staged[from..to],
            self.in_channels,
            self.in_rate,
            self.analysis_rate,
        );
        let ch = self.in_channels;
        let frames = resampled.len() / ch;
        if frames < 2 {
            return;
        }

        // -- Downmix to mono (f32, analysis rate) --
        let mut mono: Vec<f32> = Vec::with_capacity(frames);
        for f in 0..frames {
            let base = f * ch;
            let mut acc = 0.0f32;
            for c in 0..ch {
                acc += resampled[base + c];
            }
            mono.push(acc / ch as f32);
        }
        drop(resampled);

        // The window start sits on global frame boundary `frames_before`; chunk k keeps global
        // frames `[k*F, (k+1)*F)`, so kept frames start at `k*F - frames_before` in the window.
        let frames_before = (win_start as f64 / self.frame_src).round();
        let keep_from_global = (k as f64) * (self.frames_per_chunk as f64);
        let local_start = (keep_from_global - frames_before).round().max(0.0) as usize;
        let local_end = local_start + self.frames_per_chunk;

        // -- Per-frame level (DYN source baseline) --
        // Uses the DC-removed but un-normalized signal: normalization is a dynamic-range stretch
        // for pitch detection and would rewrite loudness per segment.
        {
            let dc_removed: Vec<f32> = mono
                .iter()
                .map(|&v| (v as f64 - self.mean) as f32)
                .collect();
            let lv = crate::pitch_analysis::clip_analysis::compute_frame_levels(
                &dc_removed,
                self.analysis_rate,
                self.fp,
            );
            let end = local_end.min(lv.len());
            if local_start < end {
                self.level.extend_from_slice(&lv[local_start..end]);
            }
        }

        // -- Pitch --
        if self.want_pitch {
            for v in mono.iter_mut() {
                *v = (((*v as f64 - self.mean) * self.scale) as f32).clamp(-1.0, 1.0);
            }
            match self.estimator.estimate(&mono, self.analysis_rate, self.fp) {
                Ok(f0) => {
                    let end = local_end.min(f0.len());
                    if local_start < end {
                        self.f0_hz.extend_from_slice(&f0[local_start..end]);
                    }
                }
                Err(e) => {
                    log::error!("[pitch] pitch estimation failed on chunk {k}: {e}");
                }
            }
        }
    }
}
#[cfg(test)]
mod tests;
