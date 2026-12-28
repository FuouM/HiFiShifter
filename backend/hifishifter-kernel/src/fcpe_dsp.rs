//! The parts of FCPE pitch detection that need no ONNX Runtime: the log-mel input, decoding the
//! model output and fitting it to the analysis frames. `fcpe_onnx` runs the model in between; the
//! wasm module's host runs it in onnxruntime-web.
//!
//! Design notes: docs/backend/hifishifter-kernel/fcpe_onnx.md

use crate::sync::MutexExt;
use num_complex::Complex32;
use rustfft::FftPlanner;
use std::sync::{Arc, Mutex, OnceLock};

/// Mel bands of the model input.
pub const FCPE_MELS: usize = 128;

/// FCPE model frequency range — must match the model's training parameters.
/// Source: HachiTune FCPEPitchDetector.h (open-ai-tuning/HachiTune)
/// f0ToCent(32.7) → centToF0 for 360-bin output layer.
pub const FCPE_F0_MIN_HZ: f64 = 32.7;
pub const FCPE_F0_MAX_HZ: f64 = 1975.5;

/// Precomputed cent table matching HachiTune FCPEPitchDetector::initCentTable().
/// centTable[i] = cent(32.7) + (cent(1975.5) - cent(32.7)) * i / (n_bins - 1)
static CENT_TABLE: OnceLock<Vec<f64>> = OnceLock::new();

fn get_cent_table(n_bins: usize) -> &'static [f64] {
    CENT_TABLE.get_or_init(|| {
        let n = n_bins.max(2);
        let cent_min = 1200.0 * (FCPE_F0_MIN_HZ / 10.0).log2();
        let cent_max = 1200.0 * (FCPE_F0_MAX_HZ / 10.0).log2();
        let span = cent_max - cent_min;
        (0..n)
            .map(|i| cent_min + span * (i as f64) / ((n - 1) as f64))
            .collect()
    })
}

/// Convert cent to Hz (matching HachiTune FCPEPitchDetector::centToF0).
fn cent_to_hz(cent: f64) -> f64 {
    10.0 * (2.0f64).powf(cent / 1200.0)
}

fn resample_f0_linear(values: &[f64], out_len: usize) -> Vec<f64> {
    if out_len == 0 {
        return Vec::new();
    }
    if values.is_empty() {
        return vec![0.0; out_len];
    }
    if values.len() == out_len {
        return values.to_vec();
    }
    if values.len() == 1 {
        return vec![values[0]; out_len];
    }
    if out_len == 1 {
        return vec![values[0]];
    }

    let in_len = values.len();
    let scale = (in_len - 1) as f64 / (out_len - 1) as f64;
    let mut out = vec![0.0f64; out_len];
    for (of, out_v) in out.iter_mut().enumerate() {
        let t_in = (of as f64) * scale;
        let i0 = t_in.floor() as usize;
        let i1 = (i0 + 1).min(in_len - 1);
        let frac = t_in - (i0 as f64);
        let a = values[i0];
        let b = values[i1];
        *out_v = a + (b - a) * frac;
    }
    out
}

fn sanitize_f0(mut f0: Vec<f64>, f0_floor: f64, f0_ceil: f64) -> Vec<f64> {
    let floor = f0_floor.max(1.0);
    let ceil = f0_ceil.max(floor);
    for v in &mut f0 {
        if !v.is_finite() || *v <= 0.0 {
            *v = 0.0;
            continue;
        }
        *v = v.clamp(floor, ceil);
    }
    f0
}

static CACHED_FCPE_SR: OnceLock<u32> = OnceLock::new();
static CACHED_FCPE_HOP: OnceLock<usize> = OnceLock::new();
static CACHED_FCPE_N_FFT: OnceLock<usize> = OnceLock::new();
static CACHED_FCPE_WIN: OnceLock<usize> = OnceLock::new();
static CACHED_FCPE_FMIN: OnceLock<f32> = OnceLock::new();
static CACHED_FCPE_FMAX: OnceLock<f32> = OnceLock::new();

pub(crate) fn env_fcpe_sr() -> u32 {
    *CACHED_FCPE_SR.get_or_init(|| crate::env_config::fcpe_sample_rate().unwrap_or(16_000))
}

fn env_fcpe_hop() -> usize {
    *CACHED_FCPE_HOP.get_or_init(|| crate::env_config::fcpe_hop().unwrap_or(160))
}

fn env_fcpe_n_fft() -> usize {
    *CACHED_FCPE_N_FFT.get_or_init(|| crate::env_config::fcpe_n_fft().unwrap_or(1024))
}

fn env_fcpe_win() -> usize {
    *CACHED_FCPE_WIN.get_or_init(|| crate::env_config::fcpe_win_size().unwrap_or(1024))
}

fn env_fcpe_fmin() -> f32 {
    *CACHED_FCPE_FMIN.get_or_init(|| crate::env_config::fcpe_fmin().unwrap_or(0.0))
}

fn env_fcpe_fmax(sr: u32) -> f32 {
    *CACHED_FCPE_FMAX.get_or_init(|| crate::env_config::fcpe_fmax().unwrap_or((sr as f32) * 0.5))
}

/// STFT precomputation used by every analysis and determined only by process-level constants:
/// `n_fft` / `win_size` come from `CACHED_FCPE_*` (env read once, then fixed), so the window
/// coefficients and FFT plan are built once per process. The old code rebuilt `FftPlanner::new()`
/// + `hann_window()` on every inference, called every 30 s after chunking: pure waste.
struct MelStftPlan {
    n_fft: usize,
    win_size: usize,
    window: Arc<Vec<f32>>,
    fft: Arc<dyn rustfft::Fft<f32>>,
}

static MEL_STFT_PLAN: OnceLock<Mutex<Option<Arc<MelStftPlan>>>> = OnceLock::new();

fn mel_stft_plan_cached(n_fft: usize, win_size: usize) -> Arc<MelStftPlan> {
    let slot = MEL_STFT_PLAN.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock_or_recover();
    if let Some(plan) = guard.as_ref() {
        if plan.n_fft == n_fft && plan.win_size == win_size {
            // Release the lock right after taking the Arc: the whole mel computation must not be
            // serialized by it.
            return Arc::clone(plan);
        }
    }
    let mut planner = FftPlanner::<f32>::new();
    let plan = Arc::new(MelStftPlan {
        n_fft,
        win_size,
        window: Arc::new(crate::util::numeric::hann_window(win_size)),
        fft: planner.plan_fft_forward(n_fft),
    });
    *guard = Some(Arc::clone(&plan));
    plan
}

/// The mel filter bank flattened row-major `[n_mels x n_freqs]`, also fixed by process-level
/// constants and built once. Flattened (rather than keeping `Array2`) so "dot of one mel band
/// with the power spectrum" becomes a zip-sum over one contiguous slice; `Array2` `[[m, f]]`
/// element indexing cannot vectorize in a 128 x 513 double loop.
struct MelFilterbank {
    sr: u32,
    n_fft: usize,
    n_mels: usize,
    fmin: f32,
    fmax: f32,
    flat: Arc<Vec<f32>>,
}

static MEL_FILTERBANK: OnceLock<Mutex<Option<MelFilterbank>>> = OnceLock::new();

fn mel_filterbank_cached(
    sr: u32,
    n_fft: usize,
    n_mels: usize,
    fmin: f32,
    fmax: f32,
) -> Arc<Vec<f32>> {
    let slot = MEL_FILTERBANK.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock_or_recover();
    if let Some(cached) = guard.as_ref() {
        if cached.sr == sr
            && cached.n_fft == n_fft
            && cached.n_mels == n_mels
            && cached.fmin == fmin
            && cached.fmax == fmax
        {
            return Arc::clone(&cached.flat);
        }
    }
    let n_freqs = n_fft / 2 + 1;
    let bank = crate::mel_utils::mel_filterbank_slaney(sr, n_fft, n_mels, fmin, fmax);
    let mut flat = Vec::with_capacity(n_mels * n_freqs);
    for m in 0..n_mels {
        for f in 0..n_freqs {
            flat.push(bank[[m, f]]);
        }
    }
    let flat = Arc::new(flat);
    *guard = Some(MelFilterbank {
        sr,
        n_fft,
        n_mels,
        fmin,
        fmax,
        flat: Arc::clone(&flat),
    });
    flat
}

/// Computes the log-mel spectrum, returning `(mel, n_frames)`. `time_major` picks the output
/// layout: `true` is `[n_frames x n_mels]` (one frame's mel contiguous), `false` is
/// `[n_mels x n_frames]`; the caller asks for the axis the model expects, so a `[B,T,M]` model no
/// longer needs a whole-block transpose copy.
///
/// Why per-frame fusion instead of computing the whole spectrum first and multiplying the bank:
/// the old implementation wrote the power spectrum into an `n_freqs x n_frames` (513 x T) matrix
/// and multiplied the filter bank in a second pass. That matrix was the largest single allocation
/// of analysis: at 16 kHz / hop 160, one hour of material is 360k frames, so
/// 513 x 360k x 4 B ~ 739 MB, while every column (one frame) is consumed as soon as it is
/// computed and never revisited. Fused, only an `n_freqs`-long power scratch is needed, memory is
/// decoupled from material length, and the poor cache locality of strided writes across 513 rows
/// disappears.
pub fn build_mel_from_waveform(
    waveform: &[f32],
    in_sr: u32,
    n_mels: usize,
    time_major: bool,
) -> Result<(Vec<f32>, usize), String> {
    let target_sr = env_fcpe_sr();
    let hop = env_fcpe_hop();
    let n_fft = env_fcpe_n_fft();
    let win_size = env_fcpe_win();
    let fmin = env_fcpe_fmin();
    let fmax = env_fcpe_fmax(target_sr);

    if hop == 0 || n_fft == 0 || win_size == 0 || n_mels == 0 {
        return Err("fcpe mel config invalid".to_string());
    }
    // win_size and n_fft come from two independent env vars and must be cross-checked: with
    // win_size > n_fft, `fft_buf[i]` (0..win_size reaches past n_fft) and `fft_buf[win_size..]`
    // both index out of bounds and panic. The env vars are user-configurable input, so this must
    // become a recoverable Err.
    if win_size > n_fft {
        return Err(format!(
            "fcpe mel config invalid: HIFISHIFTER_FCPE_WIN_SIZE ({win_size}) must not exceed HIFISHIFTER_FCPE_N_FFT ({n_fft})"
        ));
    }

    let y = crate::mel_utils::linear_resample_mono(waveform, in_sr, target_sr);
    let pad_left = ((win_size as isize - hop as isize) / 2).max(0) as usize;
    let pad_right = ((win_size as isize - hop as isize + 1) / 2).max(0) as usize;
    let y = crate::mel_utils::reflect_pad(&y, pad_left, pad_right);
    if y.len() < win_size {
        return Ok((vec![(1e-9f32).ln(); n_mels], 1));
    }

    let n_frames = 1 + (y.len().saturating_sub(win_size)) / hop;
    let n_freqs = n_fft / 2 + 1;

    let plan = mel_stft_plan_cached(n_fft, win_size);
    let fb = mel_filterbank_cached(target_sr, n_fft, n_mels, fmin, fmax);

    let mut fft_buf = vec![Complex32::new(0.0, 0.0); n_fft];
    // Single-frame power spectrum scratch: the only working buffer independent of frame count.
    let mut power = vec![0.0f32; n_freqs];
    let mut frame_mel = vec![0.0f32; n_mels];
    let mut mel = vec![0.0f32; n_mels * n_frames];

    for frame in 0..n_frames {
        let start = frame * hop;
        for i in 0..win_size {
            fft_buf[i] = Complex32::new(y[start + i] * plan.window[i], 0.0);
        }
        for c in &mut fft_buf[win_size..] {
            *c = Complex32::new(0.0, 0.0);
        }
        plan.fft.process(&mut fft_buf);

        for (f, p) in power.iter_mut().enumerate() {
            let c = fft_buf[f];
            *p = (c.re * c.re + c.im * c.im).sqrt();
        }

        for (m, out) in frame_mel.iter_mut().enumerate() {
            let band = &fb[m * n_freqs..(m + 1) * n_freqs];
            let mut acc = 0.0f32;
            for (b, p) in band.iter().zip(power.iter()) {
                acc += b * p;
            }
            *out = (acc.max(1e-9)).ln();
        }

        if time_major {
            mel[frame * n_mels..(frame + 1) * n_mels].copy_from_slice(&frame_mel);
        } else {
            for (m, v) in frame_mel.iter().enumerate() {
                mel[m * n_frames + frame] = *v;
            }
        }
    }

    Ok((mel, n_frames))
}

/// F0 in Hz per model frame from the output tensor of shape `dims` (0 = unvoiced).
pub fn decode_model_output_to_f0_hz(dims: &[i64], data: &[f32]) -> Vec<f64> {
    if data.is_empty() {
        return Vec::new();
    }

    // Direct F0 output: [T], [1,T] or [B,T].
    if dims.len() <= 2 {
        return data
            .iter()
            .map(|&v| {
                if v.is_finite() && v > 0.0 {
                    v as f64
                } else {
                    0.0
                }
            })
            .collect();
    }

    // Class/logit output (commonly 360 bins): [B,T,C] or [B,C,T].
    if dims.len() == 3 {
        let b = (dims[0].max(1)) as usize;
        let d1 = (dims[1].max(1)) as usize;
        let d2 = (dims[2].max(1)) as usize;

        let (t, c, btc_layout) = if d2 >= 64 {
            (d1, d2, true) // [B,T,C]
        } else if d1 >= 64 {
            (d2, d1, false) // [B,C,T]
        } else {
            (d1.max(d2), d1.min(d2).max(1), true)
        };

        if t == 0 || c == 0 {
            return Vec::new();
        }

        let total = b.saturating_mul(t).saturating_mul(c);
        if total == 0 || data.len() < total {
            return Vec::new();
        }

        // Precompute cent table matching HachiTune's initCentTable()
        let cent_table = get_cent_table(c);
        // HachiTune uses confidence threshold 0.05
        let threshold: f32 = 0.05;

        let mut out = Vec::with_capacity(t);
        for ti in 0..t {
            // Step 1: find global argmax (confidence check)
            let mut best_k = 0usize;
            let mut best_v = f32::NEG_INFINITY;

            for k in 0..c {
                let idx = if btc_layout { ti * c + k } else { k * t + ti };
                let v = data[idx];
                if v > best_v {
                    best_v = v;
                    best_k = k;
                }
            }

            // Confidence threshold (matching HachiTune)
            if best_v <= threshold {
                out.push(0.0);
                continue;
            }

            // Step 2: local weighted average in cent space (±4 bins)
            let local_start = best_k.saturating_sub(4);
            let local_end = (best_k + 4).min(c.saturating_sub(1));

            let mut weighted_sum = 0.0f64;
            let mut weight_sum = 0.0f64;

            for k in local_start..=local_end {
                let idx = if btc_layout { ti * c + k } else { k * t + ti };
                let v = data[idx] as f64;
                weighted_sum += cent_table[k] * v;
                weight_sum += v;
            }

            let hz = if weight_sum > 1e-9 {
                let cent = weighted_sum / weight_sum;
                cent_to_hz(cent)
            } else {
                0.0
            };
            out.push(hz);
        }
        return out;
    }

    data.iter()
        .map(|&v| {
            if v.is_finite() && v > 0.0 {
                v as f64
            } else {
                0.0
            }
        })
        .collect()
}

/// Analysis frames of `samples` samples at `sample_rate`.
pub fn target_frame_count(samples: usize, sample_rate: u32, frame_period_ms: f64) -> usize {
    let fp = if frame_period_ms.is_finite() && frame_period_ms > 0.1 {
        frame_period_ms
    } else {
        5.0
    };
    ((samples as f64) / (sample_rate.max(1) as f64) * 1000.0 / fp)
        .round()
        .max(1.0) as usize
}

/// Decoded model frames as `target_frames` analysis frames within the detector's range.
pub fn fit_f0_to_frames(f0: &[f64], target_frames: usize, f0_floor: f64, f0_ceil: f64) -> Vec<f64> {
    if f0.is_empty() {
        return vec![0.0; target_frames];
    }
    sanitize_f0(resample_f0_linear(f0, target_frames), f0_floor, f0_ceil)
}

#[cfg(test)]
mod tests;
