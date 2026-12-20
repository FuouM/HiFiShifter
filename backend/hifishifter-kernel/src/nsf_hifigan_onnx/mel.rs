//! Mel analysis: per-frame keyShift STFT plans, formant shift curve and mel extraction.
//!
//! Design notes: docs/backend/hifishifter-kernel/nsf_hifigan_onnx/mel.md

use super::config::NsfHifiganConfig;
use super::dsp::{dynamic_range_compression_ln, hann_window, reflect_index, reflect_pad_into};
use super::model::NsfHifiganOnnx;
use ndarray::Array2;
use num_complex::Complex32;
use rustfft::Fft;
use rustfft::FftPlanner;
use std::collections::HashMap;
use std::sync::Arc;

/// Quantization step of keyShift (semitones): 1/4 semitone = 25 cents. Finer is closer to
/// OpenUtau's continuous curve but multiplies [`ShiftPlan`]s (one FFT plan per step); +/-12
/// semitones gives 97 steps, and 25 cents is far below the formant-position JND.
pub(super) const KEY_SHIFT_QUANTUM_SEMITONES: f32 = 0.25;

/// Valid range of the formant-shift curve (cents). The UI descriptor and project range are
/// pinned to +/-1200 (see the v5 invalidation note in `synth_clip_cache`); the kernel pins it
/// again at the single cents->keyShift conversion ([`formant_shifts_for_frames`]), because a
/// project file is external input and an out-of-range value would degrade the analysis window to
/// the [`shift_n_fft`] floor n_fft=4 and silently produce garbage mel.
const FORMANT_SHIFT_CENTS_LIMIT: f32 = 1200.0;

/// Quantizes keyShift to a finite set of steps. A continuous curve would give a different
/// `n_fft` per frame and rebuild the FFT plan every frame; quantizing in the keyShift domain
/// (not the `n_fft` domain) bounds the plan count and maps a step to one `n_fft` always.
pub fn quantize_key_shift(key_shift_semitones: f32) -> f32 {
    if !key_shift_semitones.is_finite() {
        return 0.0;
    }
    (key_shift_semitones / KEY_SHIFT_QUANTUM_SEMITONES).round() * KEY_SHIFT_QUANTUM_SEMITONES
}

/// FFT length of a quantized keyShift step: `n_fft_new = round(n_fft * 2^(keyShift/12))`, at
/// least 4 (usability floor of `rustfft`; OpenUtau also needs `length >= 4`) and at most twice
/// the base length (keyShift is already clamped to +/-12 semitones; this is a numeric backstop).
pub fn shift_n_fft(key_shift_semitones: f32, base_n_fft: usize, base_win: usize) -> usize {
    let factor = 2.0f32.powf(key_shift_semitones / 12.0);
    let n = (base_n_fft as f32 * factor).round();
    let n = if n.is_finite() && n >= 4.0 {
        n as usize
    } else {
        4
    };
    n.min(base_n_fft.max(base_win).saturating_mul(2).max(4))
}

/// Analysis config of one quantized keyShift step (FFT plan + window + magnitude scale +
/// reflect pad). Unlike the fixed 2048 plan of [`NsfHifiganOnnx::mel_from_audio_fast`],
/// per-frame keyShift needs plans varying with `n_fft`; each step's result is cached here.
pub(super) struct ShiftPlan {
    /// FFT length of this step (= window length; `n_fft == win_size` in OpenUtau).
    pub(super) n_fft: usize,
    fft: Arc<dyn Fft<f32>>,
    /// Window centered to `n_fft` length (it may be shorter; torch pads it centered).
    pub(super) window: Vec<f32>,
    pub(super) frame_buf: Vec<Complex32>,
    /// `base_win / win_size_new`: compensates the overall magnitude scaling from the window change.
    bin_scale: f32,
    /// Left reflect-pad length `(win_size_new - hop) / 2`.
    pad_left: usize,
}

impl ShiftPlan {
    /// Builds one step's analysis config: `win_size_new = round(base_win * factor)` and the same
    /// value as the FFT length (always equal in OpenUtau's `PitchAdjustableMelSpectrogram`).
    /// The equality also makes the frame count independent of keyShift (`factor` cancels in
    /// `1 + (n - hop)/hop`); otherwise the mel and f0 time axes would misalign.
    pub(super) fn new(
        key_shift_semitones: f32,
        n_fft: usize,
        base_win: usize,
        hop: usize,
    ) -> Result<Self, String> {
        if hop == 0 || n_fft == 0 {
            return Err("mel: invalid config".to_string());
        }
        // Window length = FFT length (see above): symmetric Hann, no centering (offset is 0).
        let win_size = n_fft;
        let window = hann_window(win_size);

        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(n_fft);

        // binScale compensates the window change (OpenUtau: winSize / winSizeNew); 1.0 at
        // keyShift == 0, matching mel_from_audio_fast.
        let bin_scale = if key_shift_semitones.abs() > 1e-6 {
            base_win.max(1) as f32 / win_size.max(1) as f32
        } else {
            1.0
        };

        let pad_left = ((win_size as isize - hop as isize) / 2).max(0) as usize;

        Ok(Self {
            n_fft,
            fft,
            window,
            frame_buf: vec![Complex32::new(0.0, 0.0); n_fft],
            bin_scale,
            pad_left,
        })
    }
}

impl NsfHifiganOnnx {
    fn mel_from_audio_fast(&mut self, audio: &[f32]) -> Result<Vec<f32>, String> {
        let hop = self.cfg.hop_size;
        let win_size = self.cfg.win_size;
        let n_fft = self.cfg.n_fft;

        if win_size == 0 || hop == 0 || n_fft == 0 {
            return Err("mel: invalid config".to_string());
        }
        if self.window.len() != win_size {
            return Err("mel: window length mismatch".to_string());
        }
        if self.fft_buf.len() != n_fft {
            return Err("mel: fft buffer length mismatch".to_string());
        }

        let pad_left = ((win_size as isize - hop as isize) / 2).max(0) as usize;
        let pad_right = ((win_size as isize - hop as isize + 1) / 2).max(0) as usize;
        reflect_pad_into(audio, pad_left, pad_right, &mut self.pad_buf);
        let y: &[f32] = self.pad_buf.as_slice();

        let n_freqs = n_fft / 2 + 1;

        if y.len() < win_size {
            // Empty audio: return an all-zero mel matrix (ln(1e-9) after log compression).
            let n_frames = 1usize;
            let fill = dynamic_range_compression_ln(0.0);
            return Ok(vec![fill; self.cfg.num_mels * n_frames]);
        }

        let n_frames = 1 + (y.len().saturating_sub(win_size)) / hop;

        // Accumulate all frame magnitudes into mag_matrix [n_freqs, n_frames], then one matrix
        // multiply replaces the double loop and auto-vectorizes with SIMD.
        let mut mag_matrix = Array2::<f32>::zeros((n_freqs, n_frames));

        for frame in 0..n_frames {
            let start = frame * hop;

            let windowed = &y[start..start + win_size];
            for (buf_c, (&v, &win)) in self.fft_buf[..win_size]
                .iter_mut()
                .zip(windowed.iter().zip(&self.window))
            {
                *buf_c = Complex32::new(v * win, 0.0);
            }
            self.fft_buf[win_size..n_fft].fill(Complex32::new(0.0, 0.0));

            self.fft.process(&mut self.fft_buf);

            for f in 0..n_freqs {
                let c = self.fft_buf[f];
                mag_matrix[[f, frame]] = (c.re * c.re + c.im * c.im).sqrt();
            }
        }

        // Apply dynamic-range compression per element and flatten to a [n_mels * n_frames]
        // Vec<f32>.
        let mel: Vec<f32> = self
            .mel_fb_matrix
            .dot(&mag_matrix)
            .into_iter()
            .map(dynamic_range_compression_ln)
            .collect();

        Ok(mel)
    }

    /// Per-frame keyShift mel extraction (gender / formant shift), aligned to OpenUtau
    /// hifisampler's `PitchAdjustableMelSpectrogram`: FFT length and window scale by
    /// `factor = 2^(keyShift/12)` (hop unchanged), projected with the original mel basis, the
    /// magnitude spectrum is truncated/zero-padded and multiplied by `binScale`; the scaled window
    /// shifts the spectral envelope, which moves the formants.
    ///
    /// The caller guarantees `shifts.len() == frame count` ([`mel_frame_count`]); all-zero shifts
    /// must use [`Self::mel_from_audio_fast`] (see [`extract_mel_with_shifts`]) to keep the
    /// zero-offset path sample-exact.
    ///
    /// Two deliberate differences from OpenUtau: symmetric Hann (HiFiShifter's pipeline
    /// convention) instead of periodic Hann, and keyShift quantized by the caller.
    fn mel_from_audio_shifted(
        &mut self,
        audio: &[f32],
        shifts: &[f32],
    ) -> Result<Vec<f32>, String> {
        compute_shifted_mel(
            audio,
            shifts,
            &self.cfg,
            &self.mel_fb_matrix,
            &mut self.shift_plans,
        )
    }
}

/// Core of the per-frame keyShift mel computation, independent of the ORT session for testing.
/// Delegated by [`NsfHifiganOnnx::mel_from_audio_shifted`]; `cfg` / `mel_fb_matrix` /
/// `shift_plans` are parameters so tests verify spectral shifting without an inference session.
pub(super) fn compute_shifted_mel(
    audio: &[f32],
    shifts: &[f32],
    cfg: &NsfHifiganConfig,
    mel_fb_matrix: &Array2<f32>,
    shift_plans: &mut HashMap<usize, ShiftPlan>,
) -> Result<Vec<f32>, String> {
    let hop = cfg.hop_size;
    let n_freqs = cfg.n_fft / 2 + 1;
    let n_mels = cfg.num_mels;

    if audio.is_empty() {
        let fill = dynamic_range_compression_ln(0.0);
        return Ok(vec![fill; n_mels]);
    }
    if hop == 0 || cfg.n_fft == 0 {
        return Err("mel: invalid config".to_string());
    }

    let n_frames = mel_frame_count(audio.len(), hop);
    if shifts.len() != n_frames {
        return Err(format!(
            "mel: {} key shifts for {} frames",
            shifts.len(),
            n_frames
        ));
    }

    // Stage 1: make sure every step used by this segment has a plan.
    let mut frame_nfft = Vec::with_capacity(n_frames);
    for &shift in shifts {
        let n_fft = shift_n_fft(shift, cfg.n_fft, cfg.win_size);
        if let std::collections::hash_map::Entry::Vacant(vacant) = shift_plans.entry(n_fft) {
            vacant.insert(ShiftPlan::new(shift, n_fft, cfg.win_size, hop)?);
        }
        frame_nfft.push(n_fft);
    }

    // Stage 2: accumulate per-frame magnitudes as [n_freqs, n_frames]; the fixed mel basis
    // matrix multiply (stage 3) matches the fast path and keeps ndarray's optimization.
    let mut mag_matrix = Array2::<f32>::zeros((n_freqs, n_frames));
    for (frame, &n_fft) in frame_nfft.iter().enumerate() {
        // Take the step's plan out for a mutable borrow (`frame_buf` is per-frame scratch) and put
        // it back right after so the cache is not lost.
        let mut plan = shift_plans
            .remove(&n_fft)
            .ok_or_else(|| "mel: shift plan missing".to_string())?;

        // Position of the frame's first sample in the unpadded coordinate system; reflect pad
        // wraps out-of-range samples, as in reflect_pad_into of mel_from_audio_fast.
        let start = frame as isize * hop as isize - plan.pad_left as isize;
        let len = audio.len();
        for i in 0..plan.n_fft {
            let j = start + i as isize;
            let sample = if j >= 0 && (j as usize) < len {
                audio[j as usize]
            } else {
                audio[reflect_index(j, len)]
            };
            plan.frame_buf[i] = Complex32::new(sample * plan.window[i], 0.0);
        }
        plan.fft.process(&mut plan.frame_buf);

        // Resize the magnitude spectrum back to fixed `n_freqs`: truncate or zero-pad (as
        // OpenUtau).
        let usable = (plan.n_fft / 2 + 1).min(n_freqs);
        for k in 0..usable {
            let c = plan.frame_buf[k];
            mag_matrix[[k, frame]] = (c.re * c.re + c.im * c.im).sqrt() * plan.bin_scale;
        }
        shift_plans.insert(n_fft, plan);
    }

    // Stage 3: fixed mel basis projection + log compression.
    let mel: Vec<f32> = mel_fb_matrix
        .dot(&mag_matrix)
        .into_iter()
        .map(dynamic_range_compression_ln)
        .collect();
    Ok(mel)
}

// -- mel formant shift (gender / PitchAdjustableMelSpectrogram) --

/// Frame count of the mel matrix (independent of keyShift): reflect pad adds `win - hop`
/// samples, so `frames = 1 + (n - hop) / hop`. For `n < hop` one frame is returned (same as the
/// empty-audio branch of `mel_from_audio_fast`, keeping one frame-count contract).
pub fn mel_frame_count(n: usize, hop: usize) -> usize {
    if hop == 0 {
        return 1;
    }
    if n < hop {
        return 1;
    }
    1 + (n - hop) / hop
}

/// Samples the formant-shift curve (cents) per frame and converts it to keyShift (semitones),
/// `keyShift = +cents / 100`, same sign (easy to get backwards): the mel basis is built at the
/// original `n_fft` while `n_fft_new = round(n_fft * 2^(k/12))`, so content at `f` is read as
/// `f * 2^(k/12)`; `k = +12` puts it at `2f`, i.e. the formant moves up, matching
/// `formant_shift_cents` (positive = up). The result is quantized by [`quantize_key_shift`] to
/// bound the FFT plans.
pub fn formant_shifts_for_frames(
    formant_shift_at_time: &(impl Fn(f64) -> f32 + ?Sized),
    start_sec: f64,
    hop_sec: f64,
    frames: usize,
) -> Vec<f32> {
    (0..frames)
        .map(|i| {
            let abs_t = start_sec + (i as f64) * hop_sec;
            // Pin out-of-range values at the conversion entry: project files are external input
            // (JSON allows 1e9), and an extreme keyShift would degrade the analysis window to the
            // `shift_n_fft` floor (bin_scale amplified hundreds of times) and silently produce
            // garbage mel. Non-finite values are zeroed by [`quantize_key_shift`].
            quantize_key_shift(
                formant_shift_at_time(abs_t)
                    .clamp(-FORMANT_SHIFT_CENTS_LIMIT, FORMANT_SHIFT_CENTS_LIMIT)
                    / 100.0,
            )
        })
        .collect()
}

/// Uses per-frame analysis when there is a keyShift, otherwise the existing fixed-length fast
/// path: `mel_from_audio_fast` is the sole zero-offset reference, so projects without a formant
/// curve render sample-exact as before. Threshold unchanged (0.5 cents).
pub fn extract_mel_with_shifts(
    sess: &mut NsfHifiganOnnx,
    audio: &[f32],
    shifts: &[f32],
) -> Result<Vec<f32>, String> {
    // shifts are quantized: any non-zero frame forces the per-frame path.
    let has_shift = shifts.iter().any(|&s| s != 0.0);
    if !has_shift {
        return sess.mel_from_audio_fast(audio);
    }
    sess.mel_from_audio_shifted(audio, shifts)
}
