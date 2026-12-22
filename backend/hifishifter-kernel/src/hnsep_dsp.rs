//! Spectral-domain front end of harmonic/noise separation (HNSEP): STFT → mask → ISTFT.
//!
//! Design notes: docs/backend/hifishifter-kernel/hnsep_dsp.md

use num_complex::Complex;
use rustfft::FftPlanner;
use std::sync::Arc;

/// Frame-count granularity the network requires: `n_frames` must be a multiple of it.
pub const SEGMENT_FRAMES: usize = 32;

/// Periodic Hann window: `0.5(1 - cos(2πn/N))`. Periodic rather than symmetric, as in
/// `torch.hann_window(N)` and OpenUtau's `Hnsep.PeriodicHann`; it satisfies COLA at `hop = N/4`
/// and, with the window-power-normalized ISTFT below, reconstructs without amplitude modulation.
pub fn periodic_hann(len: usize) -> Vec<f64> {
    (0..len)
        .map(|n| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / len as f64).cos())
        .collect()
}

/// Intermediates of one full run of the separation pipeline. A struct so the STFT → mask → ISTFT
/// stages can be tested separately: unit tests replace the network with a constant mask and check
/// the STFT/ISTFT math without an ONNX model (as OpenUtau's `HnsepTest` does).
pub struct Separation {
    /// Input spectrum `[frames * bins]`, row-major (`bins` complex values per frame).
    pub spectrum: Vec<Complex<f64>>,
    /// Network input: `[1, 2, bins, frames]` row-major (all real parts, then all imaginary parts).
    pub mask_input: Vec<f32>,
    pub bins: usize,
    pub frames: usize,
    pub sample_len: usize,
    /// Centering-pad offset: sample `i` sits at `padded[n_fft/2 + sample_offset + i]`.
    pub sample_offset: usize,
    /// Total length taking part in OLA (padding plus `n_fft/2` on each side).
    pub padded_len: usize,
}

/// Pads the frame count to a multiple of `SEGMENT_FRAMES` and computes the centering pad. Line
/// for line the reference (`Hnsep.cs:106-113`); the formulas are on the docs page.
///
/// - `sample_len`: original sample count `T`
/// - `hop`: frame step (must be > 0)
///
/// Returns `(frames, left, length)`; `(0, 0, sample_len)` when `hop == 0`.
pub fn align_frames(sample_len: usize, hop: usize) -> (usize, usize, usize) {
    if hop == 0 {
        return (0, 0, sample_len);
    }
    let seg = SEGMENT_FRAMES * hop;
    let t1 = sample_len + hop;
    // Round up to a multiple of seg, then subtract t1 (the reference's (t1-1)/seg + 1 form)
    let t_pad = seg * t1.div_ceil(seg) - t1;
    let left = t_pad / 2 / hop * hop;
    let length = sample_len + t_pad;
    let frames = 1 + length / hop;
    (frames, left, length)
}

/// Centered STFT (zero padding) plus assembly of the network input tensor. As in the reference:
/// `padded` has length `length + n_fft` and the signal sits at `n_fft/2 + left`, zero on both
/// sides. Window length == FFT length.
///
/// - `x`: mono waveform
/// - `n_fft` / `hop`: STFT parameters (`n_fft` must be a power of 2, for rustfft)
/// - `window`: length must equal `n_fft`
///
/// Returns `Err` when `window.len() != n_fft`, `n_fft == 0`, `hop == 0` or `n_fft` is not a
/// power of 2.
pub fn stft_mask_input(
    x: &[f32],
    n_fft: usize,
    hop: usize,
    window: &[f64],
) -> Result<Separation, String> {
    if n_fft == 0 || hop == 0 {
        return Err("hnsep stft: n_fft/hop must be non-zero".to_string());
    }
    if window.len() != n_fft {
        return Err(format!(
            "hnsep stft: window len {} != n_fft {n_fft}",
            window.len()
        ));
    }
    if !n_fft.is_power_of_two() {
        return Err(format!("hnsep stft: n_fft {n_fft} must be a power of two"));
    }

    let bins = n_fft / 2 + 1;
    let sample_len = x.len();
    let (frames, left, length) = align_frames(sample_len, hop);
    let padded_len = length + n_fft;

    if frames == 0 {
        return Ok(Separation {
            spectrum: Vec::new(),
            mask_input: Vec::new(),
            bins,
            frames: 0,
            sample_len,
            sample_offset: left,
            padded_len,
        });
    }

    // Network input layout: [1, 2, bins, frames], all real parts first, then all imaginary parts.
    let mut mask_input = vec![0.0f32; 2 * bins * frames];
    let mut spectrum = vec![Complex::new(0.0, 0.0); frames * bins];

    let mut planner = FftPlanner::<f64>::new();
    let fft: Arc<dyn rustfft::Fft<f64>> = planner.plan_fft_forward(n_fft);
    let mut buf = vec![Complex::new(0.0, 0.0); n_fft];

    for m in 0..frames {
        // Frame m covers padded[m*hop .. m*hop + n_fft]
        let base = m * hop;
        for i in 0..n_fft {
            // Original-sample index for padded index j
            let j = base + i;
            let sample = if j >= n_fft / 2 + left && j < n_fft / 2 + left + sample_len {
                x[j - (n_fft / 2 + left)] as f64
            } else {
                0.0
            };
            buf[i] = Complex::new(sample * window[i], 0.0);
        }
        fft.process(&mut buf);

        let frame_off = m * bins;
        for k in 0..bins {
            spectrum[frame_off + k] = buf[k];
            mask_input[k * frames + m] = buf[k].re as f32;
            mask_input[(bins + k) * frames + m] = buf[k].im as f32;
        }
    }

    Ok(Separation {
        spectrum,
        mask_input,
        bins,
        frames,
        sample_len,
        sample_offset: left,
        padded_len,
    })
}

/// Multiplies the network's mask back into the spectrum and runs the ISTFT, returning the
/// harmonic waveform (length = original signal length).
///
/// - `sep`: from [`stft_mask_input`]
/// - `mask`: network output, same layout as `sep.mask_input` (`[1,2,bins,frames]` row-major)
/// - `n_fft` / `hop` / `window`: must be identical to those of the STFT
///
/// Returns `Err` when `mask.len() != 2 * bins * frames` (a shape mismatch is a caller bug;
/// silent truncation would produce misaligned audio).
///
/// The ISTFT normalizes by the window power sum (0 where `wsum <= 1e-11`, as in the reference);
/// negative frequencies are filled explicitly by conjugate symmetry (see the docs page).
pub fn istft_with_mask(
    sep: &Separation,
    mask: &[f32],
    n_fft: usize,
    hop: usize,
    window: &[f64],
) -> Result<Vec<f32>, String> {
    let bins = sep.bins;
    let frames = sep.frames;
    if frames == 0 || sep.sample_len == 0 {
        return Ok(vec![0.0; sep.sample_len]);
    }
    if mask.len() != 2 * bins * frames {
        return Err(format!(
            "hnsep istft: mask len {} != 2*{bins}*{frames} = {}",
            mask.len(),
            2 * bins * frames
        ));
    }
    if !n_fft.is_power_of_two() {
        return Err(format!("hnsep istft: n_fft {n_fft} must be a power of two"));
    }

    let mut planner = FftPlanner::<f64>::new();
    let ifft: Arc<dyn rustfft::Fft<f64>> = planner.plan_fft_inverse(n_fft);

    let total = sep.padded_len;
    let mut y = vec![0.0f64; total];
    let mut wsum = vec![0.0f64; total];
    let mut buf = vec![Complex::new(0.0, 0.0); n_fft];
    let scale = 1.0 / n_fft as f64;

    for m in 0..frames {
        let spec_off = m * bins;
        for k in 0..bins {
            let s = sep.spectrum[spec_off + k];
            let mr = mask[k * frames + m] as f64;
            let mi = mask[(bins + k) * frames + m] as f64;
            // Complex multiply: spec * mask
            buf[k] = Complex::new(s.re * mr - s.im * mi, s.re * mi + s.im * mr);
        }
        // DC and Nyquist must be real (spectrum constraint of a real signal)
        buf[0] = Complex::new(buf[0].re, 0.0);
        buf[bins - 1] = Complex::new(buf[bins - 1].re, 0.0);
        // Fill negative frequencies by conjugate symmetry (else only half the signal survives)
        for k in 1..bins.saturating_sub(1) {
            buf[n_fft - k] = Complex::new(buf[k].re, -buf[k].im);
        }

        ifft.process(&mut buf);

        let p = m * hop;
        for i in 0..n_fft {
            if p + i >= total {
                break;
            }
            y[p + i] += buf[i].re * scale * window[i];
            wsum[p + i] += window[i] * window[i];
        }
    }

    // Take the range of the original signal and normalize by the window power sum
    let start = n_fft / 2 + sep.sample_offset;
    let mut out = vec![0.0f32; sep.sample_len];
    for (i, o) in out.iter_mut().enumerate() {
        let j = start + i;
        if j < total {
            *o = if wsum[j] > 1e-11 {
                (y[j] / wsum[j]) as f32
            } else {
                0.0
            };
        }
    }
    Ok(out)
}

/// Full separation pipeline: STFT → `predict_mask` → ISTFT.
///
/// `predict_mask` takes the network input tensor (`[1,2,bins,frames]` row-major) and returns a
/// mask of the same shape. A closure rather than a session lets unit tests verify the math with
/// a constant mask and no model (as OpenUtau `Hnsep.Separate`). Returns the harmonic component
/// (length = `x.len()`); noise = `x − harmonic`.
pub fn separate(
    x: &[f32],
    n_fft: usize,
    hop: usize,
    window: &[f64],
    predict_mask: impl FnOnce(&[f32]) -> Result<Vec<f32>, String>,
) -> Result<Vec<f32>, String> {
    let sep = stft_mask_input(x, n_fft, hop, window)?;
    if sep.frames == 0 {
        return Ok(vec![0.0; x.len()]);
    }
    let mask = predict_mask(&sep.mask_input)?;
    istft_with_mask(&sep, &mask, n_fft, hop, window)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod e2e_hnsep {
    /// End to end: runs the real [`crate::hnsep_onnx::infer_harmonic_noise_mono`] (mask-only
    /// model + Rust STFT/ISTFT) and checks the (harmonic, noise) contract. It covers assembly
    /// (tensor shapes, output names, bins/frames derivation, h/n length and energy), the layer
    /// that breaks first when the model changes. Skipped automatically when the model is missing.
    #[test]
    fn real_path_produces_valid_separation() {
        if !crate::hnsep_onnx::is_available() {
            println!("SKIP: hnsep model unavailable");
            return;
        }
        let sr = 44_100u32;
        let n = sr as usize; // 1 s
        let mut state = 777u64;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / sr as f64;
                let mut s = 0.0;
                for k in 1..=20 {
                    s += (0.2 / k as f64)
                        * (2.0 * std::f64::consts::PI * 200.0 * k as f64 * t).sin();
                }
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let noise = ((state >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 0.3;
                (s + noise) as f32
            })
            .collect();

        // The 48 kHz path must get a genuine 48 kHz signal (same duration, different sample
        // count); otherwise resampling would alter the signal and h+n==x cannot hold in the
        // resampled domain.
        let n48 = 48_000usize;
        let mut state48 = 777u64;
        let x48: Vec<f32> = (0..n48)
            .map(|i| {
                let t = i as f64 / 48_000.0;
                let mut s = 0.0;
                for k in 1..=20 {
                    s += (0.2 / k as f64)
                        * (2.0 * std::f64::consts::PI * 200.0 * k as f64 * t).sin();
                }
                state48 = state48
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let noise = ((state48 >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * 0.3;
                (s + noise) as f32
            })
            .collect();

        for (label, input, rate) in [("mono@44.1k", x.clone(), sr), ("mono@48k", x48, 48_000u32)] {
            let (h, noise) = crate::hnsep_onnx::infer_harmonic_noise_mono(
                &format!("e2e-test-{label}"),
                &input,
                rate,
                0,
                None,
            )
            .expect("separation must succeed");

            assert_eq!(h.len(), input.len(), "{label}: harmonic length");
            assert_eq!(noise.len(), input.len(), "{label}: noise length");
            assert!(h.iter().all(|v| v.is_finite()), "{label}: harmonic finite");
            assert!(noise.iter().all(|v| v.is_finite()), "{label}: noise finite");

            let max_res = h
                .iter()
                .zip(noise.iter())
                .zip(input.iter())
                .map(|((a, b), c)| (a + b - c).abs())
                .fold(0.0f32, f32::max);
            let rms = |v: &[f32]| {
                (v.iter().map(|&a| (a as f64).powi(2)).sum::<f64>() / v.len() as f64).sqrt()
            };
            println!(
                "{label}: h_rms={:.6} n_rms={:.6} x_rms={:.6} max|h+n-x|={:.3e}",
                rms(&h),
                rms(&noise),
                rms(&input),
                max_res
            );

            // 44.1 kHz is the model's native rate and takes the passthrough path, so `h + n == x`
            // must hold exactly. At other rates it does not, because the round trip through 44100
            // is lossy (content above 22050 Hz is dropped and interpolation error is added); the
            // difference is the band-limiting round-trip error, not non-additivity of linear
            // resampling (which is linear, so `resample(h) + resample(n) == resample(h+n)`).
            if rate == 44_100 {
                assert!(
                    max_res < 1e-3,
                    "{label}: h+n must reconstruct x exactly at the native rate, got {max_res}"
                );
            }
            // Separation must be meaningful: harmonic energy dominates, but noise is non-zero
            assert!(rms(&h) > rms(&noise), "{label}: harmonic should dominate");
            assert!(rms(&noise) > 1e-6, "{label}: noise must not be empty");
            // Must not amplify energy (also applies to the resampling path)
            assert!(
                rms(&h) + rms(&noise) < rms(&input) * 3.0,
                "{label}: separation must not amplify energy"
            );
        }
    }

    /// At non-44100 output rates the stems must be resampled back to the original rate.
    ///
    /// Regression: `infer_harmonic_noise_mono` once resampled only the input to 44100 and only
    /// truncated / zero-padded the stems afterwards. At 48000 the content covered only the first
    /// 91.87% (time compressed by 8.1%) and the tail 8.1% was pure zero, so harmonic envelope and
    /// F0 time axes misaligned. This test pins the contract.
    #[test]
    fn stems_are_resampled_back_to_the_output_rate() {
        if !crate::hnsep_onnx::is_available() {
            println!("SKIP: hnsep model unavailable");
            return;
        }
        for rate in [44_100u32, 48_000, 32_000] {
            let n = rate as usize * 2; // 2 s
            let x: Vec<f32> = (0..n)
                .map(|i| {
                    let t = i as f64 / rate as f64;
                    (0..=8)
                        .map(|k| {
                            (0.2 / (k as f64 + 1.0))
                                * (2.0 * std::f64::consts::PI * 300.0 * k as f64 * t).sin()
                        })
                        .sum::<f64>() as f32
                })
                .collect();

            let (h, noise) = crate::hnsep_onnx::infer_harmonic_noise_mono(
                &format!("resample-back-{rate}"),
                &x,
                rate,
                0,
                None,
            )
            .expect("separation must succeed");

            assert_eq!(h.len(), n, "rate={rate}: harmonic must match input length");
            assert_eq!(noise.len(), n, "rate={rate}: noise must match input length");

            // Separated content must cover the whole span with no trailing zero padding. This is
            // the direct check for resampling back: without it the content ends at 44100/rate and
            // the rest is zero.
            let last_loud = h.iter().rposition(|v| v.abs() > 1e-4).unwrap_or(0);
            let coverage = last_loud as f64 / n as f64;
            assert!(
                coverage > 0.999,
                "rate={rate}: stem content must span the whole clip, but it ends at \
                 {:.2}% (missing resample back from 44100?)",
                coverage * 100.0
            );

            // The tail must not be zero (zero padding would silence the end)
            let tail = (n as f64 * 0.97) as usize;
            let tail_rms = (h[tail..].iter().map(|&a| (a as f64).powi(2)).sum::<f64>()
                / (n - tail) as f64)
                .sqrt();
            let full_rms = (h.iter().map(|&a| (a as f64).powi(2)).sum::<f64>() / n as f64).sqrt();
            assert!(
                tail_rms > full_rms * 0.05,
                "rate={rate}: tail must not be silent (tail_rms={tail_rms:.3e}, full={full_rms:.6})"
            );
        }
    }
}
