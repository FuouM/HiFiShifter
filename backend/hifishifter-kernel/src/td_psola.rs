//! TD-PSOLA (time-domain pitch-synchronous overlap-add) pitch shifting.
//!
//! Reference: E. Moulines and F. Charpentier, "Pitch-synchronous waveform
//! processing techniques for text-to-speech synthesis using diphones",
//! Speech Communication 9(5-6):453-467, 1990.
//!
//! # How it works
//! 1. **Analysis marks.** Inside voiced regions one mark is placed per pitch
//!    period, on the strongest peak (of the run's dominant polarity) near the
//!    position predicted from the previous mark. The period comes from the
//!    caller's f0 curve: in HiFiShifter that is the project's pitch line, so
//!    the marks follow the same pitch the user sees and edits. Unvoiced regions
//!    get marks on a fixed hop.
//! 2. **Grains.** Each mark owns a grain cut with an asymmetric Hann window
//!    that reaches to its two neighbouring marks (about two periods long).
//!    Adjacent windows of this shape sum to exactly 1, so with no shift the
//!    input is rebuilt sample for sample.
//! 3. **Synthesis.** Synthesis marks are laid out on the *input's* time axis,
//!    spaced by the local mark spacing divided by the pitch ratio. Each one
//!    takes the grain of the nearest analysis mark: grains are repeated when
//!    raising pitch and skipped when lowering it. Time is never scaled, so the
//!    **output has exactly the input's length** and every event stays where it
//!    was.
//! 4. **Unvoiced parts** have no pitch to move. Their grains are copied in
//!    place afterwards, weighted by `1 - (voiced window coverage)`, so
//!    voiced/unvoiced borders cross-fade instead of doubling a pulse.
//!
//! Each grain is roughly one period of the vocal-tract impulse response, so
//! the spectral envelope (formants) stays put while the pulse rate, the pitch,
//! changes. Quality drops for large downward shifts (grains stop overlapping)
//! and wherever the f0 curve is wrong (marks land on the wrong peaks).

/// Tunables for [`shift`].
#[derive(Debug, Clone, Copy)]
pub struct PsolaParams {
    /// Mark spacing in unvoiced regions, seconds.
    pub unvoiced_hop_sec: f64,
    /// Upper bound of a voiced grain's half-width, in local periods.
    pub max_half_grain_periods: f64,
    /// Pitch ratios are clamped to `[1 / max_ratio, max_ratio]`.
    pub max_ratio: f64,
}

impl Default for PsolaParams {
    fn default() -> Self {
        Self {
            unvoiced_hop_sec: 0.005,
            max_half_grain_periods: 1.5,
            // +-24 semitones, matching the renderers' stated capability.
            max_ratio: 4.0,
        }
    }
}

/// One analysis pitch mark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitchMark {
    /// Sample index; strictly increasing across the list.
    pub pos: usize,
    /// Whether the mark lies in a voiced region.
    pub voiced: bool,
    /// Local period in samples (the unvoiced hop for unvoiced marks).
    pub period: f64,
}

/// Places analysis pitch marks.
///
/// `f0_hz` holds one value per input sample; `0` (or anything not finite and
/// positive) means unvoiced. `unvoiced_hop` is in samples.
pub fn find_pitch_marks(
    x: &[f32],
    sample_rate: u32,
    f0_hz: &[f32],
    unvoiced_hop: usize,
) -> Vec<PitchMark> {
    let len = x.len().min(f0_hz.len());
    let sr = f64::from(sample_rate.max(1));
    let hop = unvoiced_hop.max(1);
    let voiced_at = |i: usize| -> Option<f64> {
        let f = f64::from(f0_hz[i]);
        (f.is_finite() && f > 0.0).then_some(f)
    };

    let mut marks: Vec<PitchMark> = Vec::new();
    let mut p = 0usize;
    // Polarity of the current voiced run and the previous voiced mark in it.
    let mut run_sign = 1.0f32;
    let mut prev_voiced: Option<usize> = None;

    while p < len {
        let last = marks.last().map(|m| m.pos);
        if let Some(f) = voiced_at(p) {
            let period = sr / f;
            let (lo, hi) = match prev_voiced {
                Some(prev) => {
                    // Search around the predicted next epoch, never closer
                    // than half a period to the previous mark.
                    let lo = (p as f64 - 0.3 * period).round().max(0.0) as usize;
                    let lo = lo.max(prev + (0.5 * period).round().max(1.0) as usize);
                    let hi = (p as f64 + 0.3 * period).round() as usize;
                    (lo, hi)
                }
                None => {
                    // First mark of a voiced run: pick the run's polarity from
                    // its first few periods, then the strongest peak within one
                    // period.
                    run_sign = dominant_polarity(x, f0_hz, p, (4.0 * period) as usize);
                    (p, (p as f64 + period).round() as usize)
                }
            };
            let hi = hi.min(len - 1);
            if lo > hi {
                // Prediction ran off the end.
                break;
            }
            let mut best = lo;
            let mut best_v = f32::NEG_INFINITY;
            for (i, &v) in x.iter().enumerate().take(hi + 1).skip(lo) {
                let v = run_sign * v;
                if v > best_v {
                    best_v = v;
                    best = i;
                }
            }
            if let Some(last) = last {
                if best <= last {
                    best = last + 1;
                }
            }
            if best >= len {
                break;
            }
            let period_here = voiced_at(best).map(|f| sr / f).unwrap_or(period);
            marks.push(PitchMark {
                pos: best,
                voiced: true,
                period: period_here,
            });
            prev_voiced = Some(best);
            p = (best as f64 + period_here).round() as usize;
        } else {
            if let Some(last) = last {
                if p <= last {
                    p = last + 1;
                }
            }
            if p >= len {
                break;
            }
            marks.push(PitchMark {
                pos: p,
                voiced: false,
                period: hop as f64,
            });
            prev_voiced = None;
            p += hop;
        }
    }
    marks
}

/// `+1` when the voiced samples in `x[start .. start + span]` peak higher on
/// the positive side, `-1` otherwise. Glottal pulses are asymmetric, and the
/// marks must sit on the same side of every period.
fn dominant_polarity(x: &[f32], f0_hz: &[f32], start: usize, span: usize) -> f32 {
    let end = (start + span.max(1)).min(x.len()).min(f0_hz.len());
    let mut max_pos = 0.0f32;
    let mut max_neg = 0.0f32;
    for i in start..end {
        if !(f0_hz[i].is_finite() && f0_hz[i] > 0.0) {
            break;
        }
        max_pos = max_pos.max(x[i]);
        max_neg = max_neg.max(-x[i]);
    }
    if max_neg > max_pos {
        -1.0
    } else {
        1.0
    }
}

/// TD-PSOLA pitch shift.
///
/// * `f0_hz`: source f0 per input sample, `0` = unvoiced.
/// * `ratio`: frequency ratio per input sample (`2.0` = one octave up).
///
/// The output always has exactly `x.len()` samples. Samples past the end of
/// `f0_hz` count as unvoiced; samples past the end of `ratio` reuse its last
/// value (or `1.0` when it is empty).
pub fn shift(
    x: &[f32],
    sample_rate: u32,
    f0_hz: &[f32],
    ratio: &[f32],
    params: &PsolaParams,
) -> Vec<f32> {
    let len = x.len();
    let mut y = vec![0.0f32; len];
    if len == 0 {
        return y;
    }

    // Pad the f0 curve so marks can cover the whole input.
    let f0_owned;
    let f0_hz = if f0_hz.len() >= len {
        &f0_hz[..len]
    } else {
        let mut v = f0_hz.to_vec();
        v.resize(len, 0.0);
        f0_owned = v;
        &f0_owned[..]
    };

    let sr = f64::from(sample_rate.max(1));
    let hop = (params.unvoiced_hop_sec * sr).round().max(8.0) as usize;
    let marks = find_pitch_marks(x, sample_rate, f0_hz, hop);
    if marks.is_empty() {
        y.copy_from_slice(x);
        return y;
    }
    let m_count = marks.len();

    // Grain half-widths per mark: up to the neighbouring marks.
    let mut left = vec![0.0f64; m_count];
    let mut right = vec![0.0f64; m_count];
    for i in 0..m_count {
        let m = marks[i].pos as f64;
        let period = marks[i].period;
        let cap = if marks[i].voiced {
            params.max_half_grain_periods * period
        } else {
            hop as f64
        };
        let dl = if i > 0 {
            m - marks[i - 1].pos as f64
        } else {
            period
        };
        let dr = if i + 1 < m_count {
            marks[i + 1].pos as f64 - m
        } else {
            period
        };
        left[i] = dl.min(cap).max(2.0);
        right[i] = dr.min(cap).max(2.0);
    }

    let max_ratio = params.max_ratio.max(1.0);
    let ratio_at = |t: usize| -> f64 {
        let r = match ratio.get(t).or(ratio.last()) {
            Some(&r) => f64::from(r),
            None => 1.0,
        };
        if r.is_finite() && r > 0.0 {
            r.clamp(1.0 / max_ratio, max_ratio)
        } else {
            1.0
        }
    };

    // Pass 1: voiced synthesis grains, accumulating their window coverage.
    let mut coverage = vec![0.0f32; len];
    let mut unvoiced_sources: Vec<usize> = Vec::new();
    let mut ts = marks[0].pos as f64;
    let mut k = 0usize; // nearest analysis mark to `ts`
    while ts < len as f64 {
        while k + 1 < m_count
            && (marks[k + 1].pos as f64 - ts).abs() <= (marks[k].pos as f64 - ts).abs()
        {
            k += 1;
        }
        let mark = marks[k];
        if mark.voiced {
            let dst = ts.round() as isize;
            let r = ratio_at(ts.round() as usize);
            overlap_add_grain(
                x,
                &mut y,
                mark.pos,
                dst,
                left[k],
                right[k],
                GrainWeight::Accumulate(&mut coverage),
            );
            // Step by the actual spacing to the next voiced mark, so a ratio
            // of 1 lands exactly on the next analysis mark (identity).
            let spacing = if k + 1 < m_count && marks[k + 1].voiced {
                (marks[k + 1].pos - mark.pos) as f64
            } else {
                mark.period
            };
            ts += (spacing / r).max(1.0);
        } else {
            if unvoiced_sources.last() != Some(&k) {
                unvoiced_sources.push(k);
            }
            let mut next = (mark.pos + hop) as f64;
            if k + 1 < m_count {
                next = next.max(marks[k + 1].pos as f64);
            }
            ts = next.max(ts + 1.0);
        }
    }

    // Pass 2: unvoiced grains, copied in place, only where voiced grains leave
    // room. This cross-fades voiced/unvoiced borders and avoids doubling a
    // pulse that the voicing decision missed.
    for &i in &unvoiced_sources {
        let m = marks[i].pos;
        overlap_add_grain(
            x,
            &mut y,
            m,
            m as isize,
            left[i],
            right[i],
            GrainWeight::FillGaps(&coverage),
        );
    }
    y
}

enum GrainWeight<'a> {
    /// Plain window; the window is added into this coverage buffer.
    Accumulate(&'a mut [f32]),
    /// Window scaled by `max(0, 1 - coverage)`.
    FillGaps(&'a [f32]),
}

/// Adds `x[src - l ..= src + r]`, windowed by an asymmetric Hann window, into
/// `y` centred on `dst`.
fn overlap_add_grain(
    x: &[f32],
    y: &mut [f32],
    src: usize,
    dst: isize,
    l: f64,
    r: f64,
    mut weight: GrainWeight<'_>,
) {
    let len = x.len() as isize;
    let src = src as isize;
    let li = l.floor() as isize;
    let ri = r.floor() as isize;
    for j in -li..=ri {
        let s = src + j;
        let d = dst + j;
        if s < 0 || s >= len || d < 0 || d >= len {
            continue;
        }
        let half = if j < 0 { l } else { r };
        let mut w = (0.5 + 0.5 * (std::f64::consts::PI * j as f64 / half).cos()) as f32;
        let (s, d) = (s as usize, d as usize);
        match &mut weight {
            GrainWeight::Accumulate(cov) => cov[d] += w,
            GrainWeight::FillGaps(cov) => w *= (1.0 - cov[d]).max(0.0),
        }
        y[d] += w * x[s];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 44_100;

    /// Deterministic white noise in [-1, 1).
    fn noise(len: usize, seed: u64) -> Vec<f32> {
        let mut s = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (0..len)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((s >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
            })
            .collect()
    }

    /// Two-pole resonator, as a crude formant filter.
    fn resonate(x: &[f32], freq: f64, bw: f64) -> Vec<f32> {
        let sr = f64::from(SR);
        let r = (-std::f64::consts::PI * bw / sr).exp();
        let a1 = 2.0 * r * (2.0 * std::f64::consts::PI * freq / sr).cos();
        let a2 = -r * r;
        let (mut y1, mut y2) = (0.0f64, 0.0f64);
        x.iter()
            .map(|&v| {
                let y0 = f64::from(v) + a1 * y1 + a2 * y2;
                y2 = y1;
                y1 = y0;
                y0 as f32
            })
            .collect()
    }

    /// Voice-like test signal: an impulse train at `f0(t)` through two
    /// formant resonators, normalised to peak 0.5.
    fn synth_voice(len: usize, f0: impl Fn(usize) -> f64) -> Vec<f32> {
        let sr = f64::from(SR);
        let mut pulses = vec![0.0f32; len];
        let mut phase = 0.0f64;
        for (i, p) in pulses.iter_mut().enumerate() {
            phase += f0(i) / sr;
            if phase >= 1.0 {
                phase -= 1.0;
                *p = 1.0;
            }
        }
        let a = resonate(&pulses, 700.0, 130.0);
        let b = resonate(&pulses, 1220.0, 70.0);
        let mut y: Vec<f32> = a.iter().zip(&b).map(|(a, b)| a + 0.5 * b).collect();
        let peak = y.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-9);
        y.iter_mut().for_each(|v| *v *= 0.5 / peak);
        y
    }

    /// f0 of `x[start..end]` by normalised autocorrelation with parabolic
    /// interpolation, searched between 60 Hz and 1000 Hz.
    fn measure_f0(x: &[f32], start: usize, end: usize) -> f64 {
        let seg = &x[start..end];
        let sr = f64::from(SR);
        let min_lag = (sr / 1000.0) as usize;
        let max_lag = (sr / 60.0) as usize;
        let n = seg.len() - max_lag;
        let acf = |lag: usize| -> f64 {
            let (mut num, mut e0, mut e1) = (0.0f64, 0.0f64, 0.0f64);
            for i in 0..n {
                let a = f64::from(seg[i]);
                let b = f64::from(seg[i + lag]);
                num += a * b;
                e0 += a * a;
                e1 += b * b;
            }
            num / (e0 * e1).sqrt().max(1e-12)
        };
        let values: Vec<f64> = (min_lag..=max_lag).map(acf).collect();
        // First peak that reaches 90 % of the global maximum (avoids
        // octave-down errors on clean periodic signals).
        let global = values.iter().cloned().fold(f64::MIN, f64::max);
        let mut best = 0usize;
        for i in 1..values.len() - 1 {
            if values[i] >= 0.9 * global && values[i] >= values[i - 1] && values[i] >= values[i + 1]
            {
                best = i;
                break;
            }
        }
        let (a, b, c) = (values[best - 1], values[best], values[best + 1]);
        let denom = a - 2.0 * b + c;
        let delta = if denom.abs() > 1e-12 {
            0.5 * (a - c) / denom
        } else {
            0.0
        };
        sr / ((min_lag + best) as f64 + delta)
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    fn semitones(st: f64) -> f32 {
        2f64.powf(st / 12.0) as f32
    }

    #[test]
    fn output_length_always_matches_input() {
        let params = PsolaParams::default();
        for len in [0usize, 1, 7, 100, 4_410, 44_100, 44_101] {
            let x = synth_voice(len, |_| 180.0);
            let f0 = vec![180.0f32; len];
            for st in [-12.0, -5.0, 0.0, 3.0, 12.0] {
                let ratio = vec![semitones(st); len];
                let y = shift(&x, SR, &f0, &ratio, &params);
                assert_eq!(y.len(), len, "len {len}, shift {st}");
            }
        }
        // Mismatched curve lengths are tolerated, output still follows `x`.
        let x = synth_voice(10_000, |_| 200.0);
        assert_eq!(shift(&x, SR, &[200.0; 50], &[1.5], &params).len(), 10_000);
        assert_eq!(shift(&x, SR, &[], &[], &params).len(), 10_000);
    }

    #[test]
    fn measured_f0_matches_target_ratio() {
        let len = SR as usize; // 1 s
        let params = PsolaParams::default();
        for &base in &[110.0f64, 180.0, 260.0] {
            let x = synth_voice(len, |_| base);
            let f0 = vec![base as f32; len];
            let measured_in = measure_f0(&x, len / 4, 3 * len / 4);
            assert!(
                (measured_in / base - 1.0).abs() < 0.01,
                "input f0 {measured_in}"
            );
            for &st in &[-7.0f64, -3.0, 2.0, 5.0, 12.0] {
                let r = semitones(st);
                let y = shift(&x, SR, &f0, &vec![r; len], &params);
                let got = measure_f0(&y, len / 4, 3 * len / 4);
                let want = base * f64::from(r);
                let err_cents = 1200.0 * (got / want).log2();
                assert!(
                    err_cents.abs() < 5.0,
                    "base {base} Hz, {st:+} st: wanted {want:.2} Hz, got {got:.2} Hz ({err_cents:.1} cents)"
                );
            }
        }
    }

    #[test]
    fn unit_ratio_reconstructs_input() {
        let len = 30_000;
        let x = synth_voice(len, |i| 150.0 + 30.0 * (i as f64 / 9_000.0).sin());
        let f0: Vec<f32> = (0..len)
            .map(|i| (150.0 + 30.0 * (i as f64 / 9_000.0).sin()) as f32)
            .collect();
        let y = shift(&x, SR, &f0, &vec![1.0; len], &PsolaParams::default());
        // Edges (before the first / after the last mark) only see half a
        // window, so compare the interior.
        let lo = 1_000;
        let hi = len - 1_000;
        let err: Vec<f32> = (lo..hi).map(|i| y[i] - x[i]).collect();
        assert!(
            rms(&err) < 1e-4 * rms(&x[lo..hi]).max(1e-9) + 1e-6,
            "identity error rms {}",
            rms(&err)
        );
    }

    #[test]
    fn unvoiced_input_passes_through() {
        let len = 20_000;
        let x: Vec<f32> = noise(len, 7).iter().map(|v| v * 0.3).collect();
        let f0 = vec![0.0f32; len];
        let y = shift(
            &x,
            SR,
            &f0,
            &vec![semitones(7.0); len],
            &PsolaParams::default(),
        );
        let lo = 500;
        let hi = len - 500;
        let err: Vec<f32> = (lo..hi).map(|i| y[i] - x[i]).collect();
        assert!(rms(&err) < 1e-4, "noise changed, error rms {}", rms(&err));
    }

    #[test]
    fn timing_is_preserved() {
        // Silence, 0.5 s of voice, silence. After shifting, the voiced region
        // must start and end where it did (no time stretching).
        let len = SR as usize;
        let on = len / 4;
        let off = 3 * len / 4;
        let voice = synth_voice(len, |_| 200.0);
        let x: Vec<f32> = (0..len)
            .map(|i| {
                if (on..off).contains(&i) {
                    voice[i]
                } else {
                    0.0
                }
            })
            .collect();
        let f0: Vec<f32> = (0..len)
            .map(|i| if (on..off).contains(&i) { 200.0 } else { 0.0 })
            .collect();
        for st in [-5.0, 7.0] {
            let y = shift(
                &x,
                SR,
                &f0,
                &vec![semitones(st); len],
                &PsolaParams::default(),
            );
            let block = 441; // 10 ms
            let env = |s: &[f32], b: usize| rms(&s[b * block..(b + 1) * block]);
            let first_loud = (0..len / block).find(|&b| env(&y, b) > 0.02).unwrap();
            let last_loud = (0..len / block).rev().find(|&b| env(&y, b) > 0.02).unwrap();
            let start_ms = first_loud as f64 * 10.0;
            let end_ms = (last_loud + 1) as f64 * 10.0;
            assert!(
                (start_ms - 250.0).abs() <= 20.0,
                "{st:+}: starts at {start_ms} ms"
            );
            assert!(
                (end_ms - 750.0).abs() <= 20.0,
                "{st:+}: ends at {end_ms} ms"
            );
            // Loudness of the voiced part stays in the same ballpark.
            let level = rms(&y[on + 2_000..off - 2_000]) / rms(&x[on + 2_000..off - 2_000]);
            assert!((0.5..2.5).contains(&level), "{st:+}: level ratio {level}");
        }
    }

    #[test]
    fn follows_a_time_varying_ratio() {
        // First half +4 st, second half -4 st.
        let len = SR as usize;
        let base = 170.0;
        let x = synth_voice(len, |_| base);
        let f0 = vec![base as f32; len];
        let ratio: Vec<f32> = (0..len)
            .map(|i| {
                if i < len / 2 {
                    semitones(4.0)
                } else {
                    semitones(-4.0)
                }
            })
            .collect();
        let y = shift(&x, SR, &f0, &ratio, &PsolaParams::default());
        assert_eq!(y.len(), len);
        let up = measure_f0(&y, len / 10, 2 * len / 5);
        let down = measure_f0(&y, 3 * len / 5, 9 * len / 10);
        let cents = |got: f64, st: f64| 1200.0 * (got / (base * 2f64.powf(st / 12.0))).log2();
        assert!(cents(up, 4.0).abs() < 5.0, "first half {up} Hz");
        assert!(cents(down, -4.0).abs() < 5.0, "second half {down} Hz");
    }

    #[test]
    fn pitch_marks_follow_the_period() {
        let len = 22_050;
        let x = synth_voice(len, |_| 147.0);
        let marks = find_pitch_marks(&x, SR, &vec![147.0; len], 220);
        assert!(marks.windows(2).all(|w| w[0].pos < w[1].pos));
        assert!(marks.iter().all(|m| m.voiced));
        let period = f64::from(SR) / 147.0;
        let spacings: Vec<f64> = marks
            .windows(2)
            .map(|w| (w[1].pos - w[0].pos) as f64)
            .collect();
        let mean = spacings.iter().sum::<f64>() / spacings.len() as f64;
        assert!((mean / period - 1.0).abs() < 0.01, "mean spacing {mean}");
        assert!(spacings.iter().all(|s| (s / period - 1.0).abs() < 0.05));
    }

    #[test]
    fn non_finite_inputs_do_not_panic_or_leak() {
        let len = 5_000;
        let x = synth_voice(len, |_| 200.0);
        let f0: Vec<f32> = (0..len)
            .map(|i| match i % 3 {
                0 => f32::NAN,
                1 => -5.0,
                _ => 200.0,
            })
            .collect();
        let ratio = vec![f32::INFINITY; len];
        let y = shift(&x, SR, &f0, &ratio, &PsolaParams::default());
        assert_eq!(y.len(), len);
        assert!(y.iter().all(|v| v.is_finite()));
    }
}
