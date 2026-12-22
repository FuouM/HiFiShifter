//! Waveform-domain growl, ported from the OpenUtau Hifisampler GRWC algorithm.
//!
//! Design notes: docs/backend/hifishifter-kernel/growl.md

use num_complex::Complex;

/// Default GRWC LFO frequency (Hz).
pub const GRWC_LFO_HZ: f64 = 80.0;
/// Default GRWC high-pass cutoff (Hz): only the band above it is modulated.
pub const GRWC_HIGHPASS_HZ: f64 = 400.0;
/// Maximum GRWC modulation depth (cents).
pub const GRWC_MAX_CENTS: f64 = 100.0;

/// Applies GRWC growl to the whole waveform.
///
/// `strength` is `0..=1`, the same scale as hifisampler's `HG / 100`. Out-of-range input is
/// clamped to the closed interval; non-finite values count as 0.
pub fn apply_growl_mono(input: &[f32], sample_rate: u32, strength: f64) -> Vec<f32> {
    if input.is_empty() || sample_rate == 0 {
        return input.to_vec();
    }
    let strength = if strength.is_finite() {
        strength.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if strength <= 0.0 {
        return input.to_vec();
    }

    let mut x = Vec::with_capacity(input.len());
    x.extend(
        input
            .iter()
            .map(|&v| if v.is_finite() { f64::from(v) } else { 0.0 }),
    );

    let (band, complement) = highpass_and_complement(&x, sample_rate, GRWC_HIGHPASS_HZ);
    let lfo = square_lfo(x.len(), sample_rate, GRWC_LFO_HZ);
    let modulated = modulate_pitch(&band, sample_rate, &lfo, strength);
    let rms_orig = rms(&band);
    let rms_new = rms(&modulated);
    let gain = if rms_new > 1.0e-10 {
        rms_orig / rms_new
    } else {
        1.0
    };

    x.iter()
        .zip(complement.iter())
        .zip(modulated.iter())
        .map(|((_, &c), &m)| (c + m * gain) as f32)
        .collect()
}

/// Applies GRWC with a per-sample strength envelope; output length always equals input.
///
/// Unlike calling [`apply_growl_mono`] per block, this runs the high-pass, the LFO and the
/// interpolation once over the whole signal and the envelope only mixes `dry` and `wet`.
/// Per-block calls reset filter and interpolation state, so seams every 50 ms become an
/// audible rough tremolo and steep strength changes are more likely to click.
///
/// `strength_at(i)` returns `0..=1`; non-finite counts as 0. An all-zero curve returns a copy.
pub fn apply_growl_envelope(
    input: &[f32],
    sample_rate: u32,
    strength_at: impl Fn(usize) -> f64,
) -> Vec<f32> {
    if input.is_empty() || sample_rate == 0 {
        return input.to_vec();
    }
    let strengths: Vec<f64> = (0..input.len())
        .map(|i| {
            let v = strength_at(i);
            if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            }
        })
        .collect();
    if !strengths.iter().any(|v| *v > 0.0) {
        return input.to_vec();
    }
    let dry: Vec<f32> = input
        .iter()
        .map(|&v| if v.is_finite() { v } else { 0.0 })
        .collect();
    let wet = apply_growl_mono(&dry, sample_rate, 1.0);
    dry.iter()
        .zip(wet.iter())
        .zip(strengths.iter())
        .map(|((&a, &b), &s)| {
            let s = s as f32;
            a * (1.0 - s) + b * s
        })
        .collect()
}

/// 4th-order Butterworth high-pass (equivalent to scipy `butter(4, wn, "high", output="sos")`),
/// returns `(highpass, input - highpass)`.
fn highpass_and_complement(x: &[f64], sample_rate: u32, cutoff_hz: f64) -> (Vec<f64>, Vec<f64>) {
    let nyq = sample_rate as f64 / 2.0;
    let wn = (cutoff_hz / nyq).clamp(0.01, 0.99);
    let sos = butter_highpass_sos(4, wn);
    let high = sos_filter(&sos, x);
    let complement = x.iter().zip(high.iter()).map(|(&a, &b)| a - b).collect();
    (high, complement)
}

/// Periodic square wave, duty 0.5 (scipy `square(2*pi*f*t)`).
fn square_lfo(n: usize, sample_rate: u32, frequency: f64) -> Vec<f64> {
    let w = 2.0 * std::f64::consts::PI * frequency;
    (0..n)
        .map(|i| {
            let phase = (w * (i as f64 / sample_rate as f64)) % (2.0 * std::f64::consts::PI);
            if phase < std::f64::consts::PI {
                1.0
            } else {
                -1.0
            }
        })
        .collect()
}

/// LFO-modulated pitch bend:
/// `ratio = 2^(lfo*strength*100/1200)`, cumulative drift high-passed at 20 Hz, then
/// interpolated at `i + drift`.
fn modulate_pitch(band: &[f64], sample_rate: u32, lfo: &[f64], strength: f64) -> Vec<f64> {
    let n = band.len();
    if n == 0 {
        return Vec::new();
    }
    let mut ratio = Vec::with_capacity(n);
    let mut ratio_sum = 0.0;
    for &l in lfo {
        let r = 2.0f64.powf(l * strength * GRWC_MAX_CENTS / 1200.0);
        ratio.push(r);
        ratio_sum += r;
    }
    let ratio_mean = ratio_sum / n as f64;

    let mut drift = Vec::with_capacity(n);
    let mut cumsum = 0.0;
    for (i, &r) in ratio.iter().enumerate() {
        cumsum += r;
        drift.push((cumsum - ratio[0]) - i as f64 * ratio_mean);
    }
    if n > 100 {
        let hp_norm = 20.0 / (sample_rate as f64 / 2.0);
        let sos = butter_highpass_sos(2, hp_norm);
        drift = sos_filter(&sos, &drift);
    }

    let mut out = Vec::with_capacity(n);
    for (i, &d) in drift.iter().enumerate() {
        let idx = (i as f64 + d).clamp(0.0, (n - 1) as f64);
        let i0 = (idx.floor() as usize).min(n - 1);
        let i1 = (i0 + 1).min(n - 1);
        let frac = idx - i0 as f64;
        out.push(band[i0] + (band[i1] - band[i0]) * frac);
    }
    out
}

/// Inverted Butterworth prototype → bilinear transform → second-order sections. The formulas
/// match OpenUtau `HifiIir.ButterHighpassSos` line by line (scipy's sos ordering semantics).
fn butter_highpass_sos(order: usize, wn: f64) -> Vec<[f64; 6]> {
    let warped = 4.0 * (std::f64::consts::PI * wn / 2.0).tan();
    let mut poles = Vec::with_capacity(order);
    let mut gain_num = Complex::new(1.0, 0.0);
    let mut gain_den = Complex::new(1.0, 0.0);
    for k in 0..order {
        let m = -(order as i32) + 1 + 2 * k as i32;
        let angle = std::f64::consts::PI * m as f64 / (2.0 * order as f64);
        let analog = -Complex::new(angle.cos(), angle.sin());
        let hp = warped / analog;
        poles.push((4.0 + hp) / (4.0 - hp));
        gain_num *= 4.0;
        gain_den *= 4.0 - hp;
    }
    let gain = (gain_num / gain_den).re;

    let mut real_pole = None;
    let mut pairs = Vec::new();
    for p in poles {
        if p.im.abs() < 1.0e-12 {
            real_pole = Some(p.re);
        } else if p.im > 0.0 {
            pairs.push(p);
        }
    }
    pairs.sort_by(|a, b| {
        a.norm()
            .partial_cmp(&b.norm())
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut sections = Vec::with_capacity(order.div_ceil(2));
    if let Some(p) = real_pole {
        sections.push([1.0, -1.0, 0.0, 1.0, -p, 0.0]);
    }
    for p in pairs {
        sections.push([1.0, -2.0, 1.0, 1.0, -2.0 * p.re, p.re * p.re + p.im * p.im]);
    }
    if let Some(first) = sections.first_mut() {
        first[0] *= gain;
        first[1] *= gain;
        first[2] *= gain;
    }
    sections
}

/// Forward second-order-section filtering (scipy `sosfilt`, zero initial state).
fn sos_filter(sections: &[[f64; 6]], x: &[f64]) -> Vec<f64> {
    let mut y = x.to_vec();
    for s in sections {
        biquad(
            s[0] / s[3],
            s[1] / s[3],
            s[2] / s[3],
            s[4] / s[3],
            s[5] / s[3],
            &mut y,
        );
    }
    y
}

/// Transposed direct form II single section, filtering in place.
fn biquad(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64, y: &mut [f64]) {
    let mut z1 = 0.0;
    let mut z2 = 0.0;
    for v in y.iter_mut() {
        let xi = *v;
        let yi = b0 * xi + z1;
        z1 = b1 * xi - a1 * yi + z2;
        z2 = b2 * xi - a2 * yi;
        *v = yi;
    }
}

fn rms(x: &[f64]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, sample_rate: u32, n: usize, amp: f64) -> Vec<f32> {
        (0..n)
            .map(|i| {
                (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / sample_rate as f64).sin())
                    as f32
            })
            .collect()
    }

    #[test]
    fn zero_strength_and_empty_input_are_bit_identical() {
        let input = sine(220.0, 48_000, 4_800, 0.5);
        assert_eq!(apply_growl_mono(&input, 48_000, 0.0), input);
        assert_eq!(apply_growl_mono(&input, 48_000, f64::NAN), input);
        assert!(apply_growl_mono(&[], 48_000, 1.0).is_empty());
    }

    #[test]
    fn output_length_and_finiteness_are_preserved() {
        let input = sine(220.0, 48_000, 12_345, 0.9);
        let out = apply_growl_mono(&input, 48_000, 1.0);
        assert_eq!(out.len(), input.len());
        assert!(out.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn growl_changes_the_high_band_but_preserves_low_fundamental() {
        // A 220 Hz tone lies below the 400 Hz high-pass, so GRWC should barely touch it;
        // a 2 kHz tone lies in the passband and should be modulated, producing new sidebands.
        let low = sine(220.0, 48_000, 24_000, 0.5);
        let low_out = apply_growl_mono(&low, 48_000, 1.0);
        let delta_low = low
            .iter()
            .zip(low_out.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(delta_low < 0.05, "低频不应被大幅调制，实测 {delta_low}");

        let high = sine(2_000.0, 48_000, 24_000, 0.5);
        let high_out = apply_growl_mono(&high, 48_000, 1.0);
        let delta_high = high
            .iter()
            .zip(high_out.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(delta_high > 0.1, "高频应被调制，实测 {delta_high}");
    }

    #[test]
    fn strong_parameters_stay_bounded_and_loudness_matched() {
        let input = sine(220.0, 44_100, 44_100, 0.4);
        let out = apply_growl_mono(&input, 44_100, 1.0);
        let in_rms = rms(&input.iter().map(|&v| f64::from(v)).collect::<Vec<_>>());
        let out_rms = rms(&out.iter().map(|&v| f64::from(v)).collect::<Vec<_>>());
        assert!(out.iter().all(|v| v.abs() <= 4.0), "调制后不应出现异常大值");
        assert!(
            (out_rms / in_rms - 1.0).abs() < 0.5,
            "RMS 应保持同量级，in={in_rms}, out={out_rms}"
        );
    }

    #[test]
    fn envelope_is_continuous_at_zero_strength_and_supports_ramps() {
        let input = sine(2_000.0, 48_000, 12_000, 0.4);
        let out = apply_growl_envelope(&input, 48_000, |i| {
            // First 1/4 is 0 → must equal the dry signal bit for bit; last 1/2 ramps to 1.
            if i < 3_000 {
                0.0
            } else {
                ((i - 3_000) as f64 / 9_000.0).min(1.0)
            }
        });
        assert_eq!(&out[..3_000], &input[..3_000]);
        assert!(out.iter().all(|v| v.is_finite()));
        assert!(out.len() == input.len());
    }
}
