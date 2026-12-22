//! Tension on the harmonic branch in the STFT domain: reshapes the spectrum per harmonic by Rd.
//!
//! Design notes: docs/backend/hifishifter-kernel/rd_tension.md

use crate::glottal_rd::GlottalRd;
use num_complex::Complex;
use rustfft::FftPlanner;
use std::sync::Arc;

pub const N_FFT: usize = 2048;
/// STFT hop; also the frame-step contract of the source f0 / tension curves.
pub const HOP: usize = 256;

const HARMONIC_HALF_WIDTH_F0: f64 = 0.3;
const LOG_FLOOR: f64 = 1e-12;
const SMOOTH_SECONDS: f64 = 0.02;

pub struct RdTension;

impl RdTension {
    /// Applies tension to a harmonic waveform: STFT ([`N_FFT`], [`HOP`]), per-frame Rd fit from the
    /// **source f0**, 0.02 s Rd smoothing, then per voiced frame the gains of the **target f0**
    /// harmonics for `TenseRd(rd, tension)`, then ISTFT.
    ///
    /// - `source_f0`: Hz (`<= 0` = unvoiced), one value per [`HOP`] samples
    /// - `tension_at`: tension (-100..100) at a **sample position**
    /// - `target_f0_at`: Hz at a **sample position**; frames with `<= 0` are skipped
    ///
    /// Empty `x`, zero sample rate, or zero tension everywhere returns a copy of the input. The
    /// output length equals `x.len()` (silence if the input is shorter than `N_FFT`).
    pub fn apply(
        x: &[f32],
        source_f0: &[f64],
        sample_rate: u32,
        tension_at: impl Fn(usize) -> f64,
        target_f0_at: impl Fn(usize) -> f64,
    ) -> Vec<f32> {
        if x.is_empty() || sample_rate == 0 {
            return x.to_vec();
        }

        // Pad to a multiple of HOP so the ISTFT covers every sample (as OpenUtau does).
        let padded_len = x.len().div_ceil(HOP) * HOP;
        let mut signal = vec![0.0f64; padded_len];
        for (i, &v) in x.iter().enumerate() {
            signal[i] = v as f64;
        }

        let window = periodic_hann(N_FFT);
        let (mut spec, frames) = stft_spectrum(&signal, &window);
        if frames == 0 {
            return vec![0.0; x.len()];
        }
        let bin_hz = sample_rate as f64 / N_FFT as f64;
        let bins = N_FFT / 2 + 1;

        let mut rd = vec![0.0f64; frames];
        let mut voiced = vec![false; frames];
        for m in 0..frames {
            let f0 = source_f0.get(m).copied().unwrap_or(0.0);
            if !(f0 > 0.0) {
                continue;
            }
            // As in the reference: take harmonics by `MAX_FIT_HZ / f0` only; the cap is applied
            // inside `GlottalRd::fit` (`MAX_FIT_HARMONICS`), not here.
            let harmonics = (GlottalRd::MAX_FIT_HZ / f0) as usize;
            if harmonics < 2 {
                continue;
            }
            let amplitudes =
                Self::harmonic_peaks(&spec[m * bins..(m + 1) * bins], f0, bin_hz, harmonics);
            if amplitudes.len() < 2 {
                continue;
            }
            rd[m] = GlottalRd::fit(&amplitudes, f0);
            voiced[m] = true;
        }

        let smooth_window =
            ((SMOOTH_SECONDS * sample_rate as f64 / HOP as f64).round() as usize).max(1);
        let rd = GlottalRd::smooth(&rd, &voiced, smooth_window);

        let mut any_applied = false;
        for m in 0..frames {
            if !voiced[m] {
                continue;
            }
            let t = tension_at(m * HOP);
            if !t.is_finite() || t.abs() < 1e-9 {
                continue;
            }
            let target = target_f0_at(m * HOP);
            if !(target > 0.0) {
                continue;
            }
            // Harmonic count up to Nyquist for the target f0.
            // Do not cap with MAX_HARMONICS here (see docs page, `RdTension::apply`).
            let n = ((sample_rate as f64 / 2.0 / target) as usize).max(1);
            let gains = GlottalRd::gains(rd[m], GlottalRd::tense_rd(rd[m], t), target, n);
            let frame = &mut spec[m * bins..(m + 1) * bins];
            for (k, bin) in frame.iter_mut().enumerate() {
                *bin *= GlottalRd::gain_at(&gains, target, k as f64 * bin_hz);
            }
            any_applied = true;
        }

        if !any_applied {
            return x.to_vec();
        }

        let y = istft(&spec, frames, &window);
        let mut result = vec![0.0f32; x.len()];
        for (i, out) in result.iter_mut().enumerate() {
            if let Some(&v) = y.get(i) {
                *out = v as f32;
            }
        }
        result
    }

    /// Picks magnitude peaks near each harmonic of f0 in one STFT frame `bins` (length
    /// `N_FFT/2 + 1`): the largest bin within `0.3*f0/binHz` of `k*f0/binHz`, refined by parabolic
    /// interpolation of the log magnitude. A harmonic out of bounds truncates the result to the
    /// first `k-1` peaks (as OpenUtau); callers skip frames with fewer than 2.
    pub fn harmonic_peaks(bins: &[Complex<f64>], f0: f64, bin_hz: f64, n: usize) -> Vec<f64> {
        if n == 0 || bins.len() < 3 || !(f0 > 0.0) || !(bin_hz > 0.0) {
            return Vec::new();
        }
        let mut peaks = Vec::with_capacity(n);
        let half_width = HARMONIC_HALF_WIDTH_F0 * f0 / bin_hz;
        let last_bin = bins.len() - 2; // best+1 must be indexable

        for k in 1..=n {
            let center = k as f64 * f0 / bin_hz;
            let lo = (1.0f64).max(center - half_width) as usize;
            let hi_f = (last_bin as f64).min(center + half_width);
            if hi_f < lo as f64 {
                break;
            }
            let hi = hi_f as usize;
            if hi < lo || lo < 1 {
                break;
            }

            let mut best = lo;
            for b in (lo + 1)..=hi {
                if bins[b].norm() > bins[best].norm() {
                    best = b;
                }
            }
            if best == 0 || best + 1 >= bins.len() {
                break;
            }

            let a = (bins[best - 1].norm() + LOG_FLOOR).ln();
            let c = (bins[best].norm() + LOG_FLOOR).ln();
            let d = (bins[best + 1].norm() + LOG_FLOOR).ln();
            let curvature = a - 2.0 * c + d;
            let p = if curvature < 0.0 {
                0.5 * (a - d) / curvature
            } else {
                0.0
            };
            peaks.push((c - 0.25 * (a - d) * p).exp());
        }
        peaks
    }
}

/// Periodic Hann window `0.5(1 - cos(2πn/N))` (matches OpenUtau `HifiStft.HannWindow`).
fn periodic_hann(len: usize) -> Vec<f64> {
    if len == 0 {
        return Vec::new();
    }
    (0..len)
        .map(|n| {
            let phase = (2.0 * std::f64::consts::PI * n as f64) / len as f64;
            0.5 - 0.5 * phase.cos()
        })
        .collect()
}

/// Index mapping for `center=True` reflect padding (numpy `reflect`).
fn reflect_index(i: isize, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let period = 2 * (len as isize - 1);
    let mut m = i % period;
    if m < 0 {
        m += period;
    }
    if m < len as isize {
        m as usize
    } else {
        (period - m) as usize
    }
}

/// STFT (like `torch.stft(center=True, pad_mode="reflect")`) with a periodic Hann window; returns
/// (flat spectrum, frame count), frame `m` is `[m*bins..(m+1)*bins]`.
fn stft_spectrum(signal: &[f64], window: &[f64]) -> (Vec<Complex<f64>>, usize) {
    let pad = N_FFT / 2;
    let len = signal.len();
    if len == 0 {
        return (Vec::new(), 0);
    }
    let padded_len = pad + len + pad;
    if padded_len < N_FFT {
        return (Vec::new(), 0);
    }
    let frames = 1 + (padded_len - N_FFT) / HOP;

    let mut planner = FftPlanner::<f64>::new();
    let fft: Arc<dyn rustfft::Fft<f64>> = planner.plan_fft_forward(N_FFT);
    let bins = N_FFT / 2 + 1;

    let mut out = vec![Complex::new(0.0, 0.0); frames * bins];
    let mut buf = vec![Complex::new(0.0, 0.0); N_FFT];
    for m in 0..frames {
        let start = m * HOP;
        for i in 0..N_FFT {
            let j = start as isize + i as isize - pad as isize;
            let sample = if j >= 0 && (j as usize) < len {
                signal[j as usize]
            } else {
                signal[reflect_index(j, len)]
            };
            buf[i] = Complex::new(sample * window[i], 0.0);
        }
        fft.process(&mut buf);
        out[m * bins..(m + 1) * bins].copy_from_slice(&buf[..bins]);
    }
    (out, frames)
}

/// `center=True` ISTFT (overlap-add, window-square normalisation); returns `HOP*(frames-1)`
/// samples.
fn istft(spec: &[Complex<f64>], frames: usize, window: &[f64]) -> Vec<f64> {
    if frames == 0 {
        return Vec::new();
    }
    let bins = N_FFT / 2 + 1;
    let total = N_FFT + HOP * (frames - 1);

    let mut planner = FftPlanner::<f64>::new();
    let ifft: Arc<dyn rustfft::Fft<f64>> = planner.plan_fft_inverse(N_FFT);

    let mut y = vec![0.0f64; total];
    let mut wsum = vec![0.0f64; total];
    let mut buf = vec![Complex::new(0.0, 0.0); N_FFT];

    for m in 0..frames {
        let frame = &spec[m * bins..(m + 1) * bins];
        buf.fill(Complex::new(0.0, 0.0));
        buf[..bins].copy_from_slice(frame);

        // Hermitian reconstruction (easy to forget): rustfft's complex inverse does not fill
        // negative frequencies, so leaving bins[N/2+1..] at 0 halves every component.
        // Build the conjugate-symmetric spectrum explicitly: buf[N-k] = conj(buf[k]).
        for k in 1..bins.saturating_sub(1) {
            buf[N_FFT - k] = Complex::new(buf[k].re, -buf[k].im);
        }
        buf[0] = Complex::new(buf[0].re, 0.0);
        buf[bins - 1] = Complex::new(buf[bins - 1].re, 0.0);

        ifft.process(&mut buf);

        let scale = 1.0 / N_FFT as f64;
        let p = m * HOP;
        for i in 0..N_FFT {
            let v = buf[i].re * scale * window[i];
            y[p + i] += v;
            wsum[p + i] += window[i] * window[i];
        }
    }

    let start = N_FFT / 2;
    let length = total.saturating_sub(N_FFT);
    let mut result = vec![0.0f64; length];
    for (i, out) in result.iter_mut().enumerate() {
        let j = start + i;
        if j < total {
            *out = if wsum[j] > 1e-11 { y[j] / wsum[j] } else { 0.0 };
        }
    }
    result
}

#[cfg(test)]
mod tests;
