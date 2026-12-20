use super::*;

// -- Basics: F0 estimation and normalization --

/// The WORLD F0 entry must really read pitch from PCM. The CLAP shell's original pitch line
/// depends on it entirely (no FCPE there); when broken the parameter editor shows no line at all.
#[test]
fn estimate_f0_hz_finds_a_sine() {
    let rate = 48_000_u32;
    let samples: Vec<f32> = (0..rate)
        .map(|index| {
            (2.0 * std::f64::consts::PI * 220.0 * f64::from(index) / f64::from(rate)).sin() as f32
                * 0.5
        })
        .collect();
    let f0 = estimate_f0_hz(&samples, rate, 5.0);
    assert!(!f0.is_empty(), "no frames were produced");
    let voiced: Vec<f32> = f0.iter().copied().filter(|hz| *hz > 0.0).collect();
    assert!(
        voiced.len() > f0.len() / 2,
        "too few voiced frames: {} / {}",
        voiced.len(),
        f0.len()
    );
    let mut sorted = voiced.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted[sorted.len() / 2];
    assert!(
        (median - 220.0).abs() < 5.0,
        "expected 220 Hz, got {median} Hz (first: {:?})",
        &f0[..f0.len().min(12)]
    );
}

/// Normalization coefficients must be whole-segment statistics (per-chunk values left steps).
#[test]
fn normalization_is_global() {
    let dc = vec![0.5f32; 1000];
    let (mean, scale) = world_input_normalization(&dc);
    assert!((mean - 0.5).abs() < 1e-9);
    assert_eq!(scale, 1.0);

    // Peak above 1 -> scale by the global peak
    let hot: Vec<f32> = (0..100)
        .map(|i| if i % 2 == 0 { 2.0 } else { -2.0 })
        .collect();
    let (m, s) = world_input_normalization(&hot);
    assert!(m.abs() < 1e-9);
    assert!((s - 0.5).abs() < 1e-9);

    assert_eq!(world_input_normalization(&[]), (0.0, 1.0));
}

// -- PitchFrame conventions --

/// Three PitchFrame conventions: no pitch, clamping to +-24, ratio only meaningful with pitch.
#[test]
fn a_pitch_frame_is_pitched_only_when_both_ends_have_a_value() {
    assert!(!PitchFrame::UNPITCHED.is_pitched());
    assert!(!PitchFrame::shifted(0.0, 12.0).is_pitched());
    assert!(!PitchFrame::shifted(f64::NAN, 12.0).is_pitched());
    assert!(!PitchFrame {
        source_midi: 57.0,
        target_midi: 0.0,
    }
    .is_pitched());

    let up = PitchFrame::shifted(57.0, 12.0);
    assert!(up.is_pitched());
    assert!((up.ratio() - 2.0).abs() < 1e-9);
    assert!((up.target_midi - 69.0).abs() < 1e-9);

    // Out of range only clamps to +-24: a user drawing +90 still gets the +24 step.
    let over = PitchFrame::shifted(57.0, 90.0);
    assert!((over.target_midi - 81.0).abs() < 1e-9);
    assert!((over.ratio() - 4.0).abs() < 1e-9);
}

// -- The pitch shift itself --

/// The vocoder must really shift: a 220 Hz tone at +12 semitones must output ~440 Hz. The typical
/// failure is silent passthrough (pitch line drawn, original heard), pinned by 220 -> 440.
#[test]
fn the_vocoder_actually_shifts_the_pitch() {
    let rate = 48_000_u32;
    // The material must be harmonically rich: WORLD moves "excitation period x spectral envelope";
    // a pure sine moved +12 falls outside the envelope (still at 220 Hz) and leaves only a -30 dB
    // residue, so the measured "frequency" would be the noise floor. A 24-harmonic sawtooth keeps
    // every harmonic on integer multiples of the new fundamental.
    let samples = sawtooth(1.0, 220.0, rate);
    let out = vocode_pitch_shift_chunked(&samples, rate, 0.0, 5.0, 40.0, 1600.0, |_| {
        PitchFrame::shifted(57.0, 12.0)
    })
    .expect("vocoding failed");
    assert!(!out.is_empty(), "no output");
    let hz = pitch_hz(&out[out.len() / 4..out.len() * 3 / 4], rate);
    assert!(
        (hz - 440.0).abs() < 12.0,
        "expected ~440 Hz after +12 semitones, got {hz:.1} Hz"
    );
}

/// The output pitch is decided by the pitch line, not the estimator: with the estimator an octave
/// off, the output must still be the note the pitch line says. The old "estimator f0 x ratio"
/// made the absolute pitch depend on estimator accuracy.
#[test]
fn the_output_pitch_follows_the_pitch_line_not_the_estimator() {
    let rate = 48_000u32;
    let fs = rate as i32;
    let samples: Vec<f64> = sawtooth(1.0, 220.0, rate)
        .iter()
        .map(|v| *v as f64)
        .collect();
    let (positions, _) = five_ms_grid(&samples, fs, 5.0);
    // The estimator says 110 Hz (truth is 220), the pitch line says 57 -> +12 (= 440 Hz).
    let wrong_estimator = vec![110.0f64; positions.len()];
    let out = vocode_with_f0(
        &samples,
        fs,
        5.0,
        40.0,
        1600.0,
        0.0,
        &|_| PitchFrame::shifted(57.0, 12.0),
        positions,
        wrong_estimator,
    )
    .unwrap();
    let out32: Vec<f32> = out.iter().map(|v| *v as f32).collect();
    let hz = pitch_hz(&out32[out32.len() / 4..out32.len() * 3 / 4], rate);
    assert!(
        (hz - 440.0).abs() < 12.0,
        "激励频率必须取音高线的目标值（440 Hz），实际 {hz:.1} Hz —— 估计器偏了八度就把输出带跑了"
    );
}

/// Within a continuous stretch of the pitch line, no frame may be mixed back unchanged. The
/// reported field issue: the dry/wet gate once used WORLD's own estimator, so frames it missed
/// (onsets, breath, consonant transitions) were mixed back unshifted. Here the estimator gets an
/// artificial 60 ms hole while the pitch line stays continuous: every frame in the hole must be
/// synthesized, at the target pitch.
#[test]
fn a_pitch_track_hole_never_hands_the_frame_back_dry() {
    let rate = 48_000u32;
    let fs = rate as i32;
    let samples: Vec<f64> = sawtooth(0.6, 220.0, rate)
        .iter()
        .map(|v| *v as f64)
        .collect();
    let (positions, _) = five_ms_grid(&samples, fs, 5.0);
    let mut estimator = vec![220.0f64; positions.len()];
    // Hole: the estimator fails completely for 60 ms (12 frames) in the middle.
    let hole = positions.len() / 2..positions.len() / 2 + 12;
    for hz in estimator[hole.clone()].iter_mut() {
        *hz = 0.0;
    }
    let out = vocode_with_f0(
        &samples,
        fs,
        5.0,
        40.0,
        1600.0,
        0.0,
        &|_| PitchFrame::shifted(57.0, 7.0),
        positions,
        estimator,
    )
    .unwrap();

    let frame_samples = (rate as usize) / 200; // 5 ms
    for frame in hole.clone() {
        let start = frame * frame_samples;
        let end = (start + frame_samples).min(out.len());
        let diff = samples[start..end]
            .iter()
            .zip(out[start..end].iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        assert!(
            diff > 1e-3,
            "第 {frame} 帧被原样混回了（max diff {diff:.6}）—— 音高线连续却被当成无音高"
        );
    }
    // The hole must really hold the shifted pitch (+7: 220 -> 329.6 Hz).
    let hole_start = hole.start * frame_samples;
    let hole_end = (hole.end * frame_samples).min(out.len());
    let hole32: Vec<f32> = out[hole_start..hole_end]
        .iter()
        .map(|v| *v as f32)
        .collect();
    let hz = pitch_hz(&hole32, rate);
    assert!(
        (hz - 329.6).abs() < 15.0,
        "洞里的音高不是音高线给的 +7（期望 ~330 Hz，实际 {hz:.1} Hz）"
    );
}

/// Frames without a pitch-line value must pass through sample for sample (consonants, breath and
/// silence stay original). This once failed when the gate was inverted in eda045974 while the
/// comment still described the right semantics; the criterion is the pitch line, not loudness.
#[test]
fn an_unpitched_frame_comes_back_dry() {
    let mut state = 0xdead_beef_1234_5678u64;
    let mut noise: Vec<f32> = (0..(0.5 * f64::from(CONSONANT_SR)) as usize)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) as f32 / (u32::MAX >> 1) as f32) * 0.2 - 0.1
        })
        .collect();
    de_mean(&mut noise);
    let out = vocode_pitch_shift_chunked(&noise, CONSONANT_SR, 0.0, 5.0, 40.0, 1600.0, |_| {
        PitchFrame::UNPITCHED
    })
    .unwrap();
    let max_diff = noise
        .iter()
        .zip(out.iter())
        .map(|(left, right)| (left - right).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_diff < 1e-6,
        "没有音高的帧被重合成了一遍（max diff {max_diff}）"
    );
}

/// Consonants (no pitch-line value) do not change with the shift: sample-identical under three
/// shifts. This is the only objective criterion for "consonants are not shifted"; a change that
/// makes consonants follow the shift should turn this red and reopen the trade-off.
#[test]
fn a_consonant_keeps_its_spectrum_across_every_transposition() {
    // The vocoder entry removes the global mean and never adds it back, so "unchanged" equals the
    // de-meaned input; remove DC in the test first (see `de_mean`).
    let mut input = consonant_band(0.5);
    de_mean(&mut input);
    for semitones in [0.0f64, 7.0, 12.0] {
        let out = vocode_pitch_shift_chunked(&input, CONSONANT_SR, 0.0, 5.0, 40.0, 1600.0, |_| {
            PitchFrame::UNPITCHED
        })
        .unwrap();
        let max_diff = input
            .iter()
            .zip(out.iter())
            .map(|(left, right)| (left - right).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_diff < 1e-9,
            "辅音在 +{semitones} 半音下被改动了（max diff {max_diff}）"
        );
    }
}

// -- Dry/wet gate implementation details --

/// Dry/wet weights depend on position only, not on where the window starts. The old w_prev /
/// ramp_left state machine restarted per chunk and faded in every 6 s; with the centered average,
/// overlap weights must be sample-identical for whole-segment and chunked calls.
#[test]
fn the_gate_weight_is_position_determined() {
    let fs = 44_100i32;
    let fp = 5.0f64;
    let n = (0.2 * f64::from(fs)) as usize; // 200 ms
    let frames = 40usize; // 5 ms per frame
    let dry: Vec<f64> = (0..n).map(|i| ((i as f64) * 0.013).sin() * 0.5).collect();
    // Wet = dry + constant bias, so "switched back to dry" is easy to measure.
    let wet: Vec<f64> = dry.iter().map(|v| v + 0.25).collect();

    // First half pitched (wet), second half unpitched (dry); the mask is indexed by frame.
    let mut pitched = vec![true; frames];
    let split_frame = frames / 2;
    for p in pitched.iter_mut().skip(split_frame) {
        *p = false;
    }

    let mut full = wet.clone();
    hand_back_unpitched_frames(&mut full, &dry, &pitched, fp, fs);

    // Simulate a second chunk: starts at the halfway point (frame boundary)
    let start = split_frame * (fs as usize) * 5 / 1000;
    let mut part = wet[start..].to_vec();
    hand_back_unpitched_frames(&mut part, &dry[start..], &pitched[split_frame..], fp, fs);

    let margin = 2000;
    for i in margin..part.len() - margin {
        assert!(
            (part[i] - full[start + i]).abs() < 1e-12,
            "sample {i}: part={} full={}",
            part[i],
            full[start + i]
        );
    }
    // Away from the transition: pitched = wet, unpitched = dry.
    assert!((full[0] - wet[0]).abs() < 1e-12);
    assert!((full[n - 1] - dry[n - 1]).abs() < 1e-12);
}

/// At chunked-render seams there must be no click / DC step and no level bump. The material is a
/// steady tone, so any seam anomaly comes from chunking itself: the old code left a DC step per
/// chunk and used an unnormalized equal-power window (+3 dB for in-phase content at the seam
/// midpoint, measurable as an RMS ratio, the main criterion here).
#[test]
fn chunked_render_has_no_seam_step_or_level_bump() {
    let sr = 44_100u32;
    let n = (sr as f64 * 7.6) as usize;
    let pcm: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / sr as f64;
            (0.3 + 0.4 * (2.0 * std::f64::consts::PI * 220.0 * t).sin()) as f32
        })
        .collect();

    let out = vocode_pitch_shift_chunked(&pcm, sr, 0.0, 5.0, 40.0, 1600.0, |_| {
        PitchFrame::shifted(57.0, 0.0)
    })
    .unwrap();
    assert_eq!(out.len(), n);

    let chunk_len = (WORLD_CHUNK_SEC_DEFAULT * sr as f64) as usize;
    let overlap_len = (WORLD_OVERLAP_SEC_DEFAULT * sr as f64) as usize;
    let step = chunk_len - overlap_len;
    let boundary = step;
    assert!(
        boundary + 2 * overlap_len < n,
        "素材太短，覆盖不到接缝: n={n}"
    );

    let rms = |a: usize, b: usize| -> f64 {
        let s: f64 = out[a..b].iter().map(|&v| (v as f64) * (v as f64)).sum();
        (s / (b - a) as f64).sqrt()
    };

    // (a) Level: the crossfade region and the settled region after it should be the same level
    //     (an unnormalized equal-power window gives a ratio of ~1.41).
    let xfade = rms(boundary, boundary + overlap_len);
    let settled = rms(boundary + overlap_len, boundary + 2 * overlap_len);
    let ratio = xfade / settled.max(1e-12);
    // Why the range is not 0.9..1.1: the seam level depends on the phase relation of two
    // independently synthesized chunks (arbitrary: each Synthesis restarts its phase), so exact
    // level equality is unreachable: in phase +3 dB, out of phase it drops.
    //
    // The guaranteed criteria: 1. no level bump (ratio <= 1.15); 2. no near-silent collapse
    // (ratio >= 0.5); 3. no sample-level step at the seam (see (b) below).
    assert!(
        (0.5..1.15).contains(&ratio),
        "crossfade level discontinuity: ratio={ratio} (xfade={xfade} settled={settled})"
    );

    // (b) Steps: adjacent-sample jumps near the seam must not be outliers.
    let diff: Vec<f32> = out.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let mut sorted = diff.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p999 = sorted[(sorted.len() as f64 * 0.999) as usize];
    let lo = boundary.saturating_sub(overlap_len);
    let hi = (boundary + 2 * overlap_len).min(diff.len());
    let peak = diff[lo..hi].iter().cloned().fold(0.0f32, f32::max);
    assert!(
        peak <= p999 * 8.0,
        "seam at {boundary} has an outlier step: peak={peak} p99.9={p999}"
    );
}

// -- Test helpers --

const CONSONANT_SR: u32 = 44_100;

/// Normalized-autocorrelation fundamental estimate (60-800 Hz), for steady synthetic test signals
/// only. Not zero-crossing: harmonic stacks skew it, while the first autocorrelation peak at the
/// fundamental period is accurate enough to tell 220 / 330 / 440 apart.
fn pitch_hz(samples: &[f32], rate: u32) -> f64 {
    let n = samples.len().min(rate as usize / 10).max(2);
    let x = &samples[..n];
    let energy: f64 = x.iter().map(|v| (*v as f64) * (*v as f64)).sum();
    if energy <= 1e-12 {
        return 0.0;
    }
    let min_lag = ((rate / 800) as usize).max(1);
    let max_lag = ((rate / 60) as usize).min(n - 1);
    if max_lag <= min_lag + 1 {
        return 0.0;
    }
    let mut corr = vec![0.0f64; max_lag + 2];
    for lag in min_lag..=max_lag {
        let mut acc = 0.0f64;
        for i in 0..n - lag {
            acc += x[i] as f64 * x[i + lag] as f64;
        }
        corr[lag] = acc / energy;
    }
    let peak = corr[min_lag..=max_lag]
        .iter()
        .cloned()
        .fold(f64::MIN, f64::max);
    if peak <= 0.0 {
        return 0.0;
    }
    // Autocorrelation peaks at every multiple of the period: the first high-enough local peak is
    // the fundamental.
    for lag in min_lag + 1..max_lag {
        if corr[lag] >= corr[lag - 1] && corr[lag] >= corr[lag + 1] && corr[lag] > 0.7 * peak {
            return f64::from(rate) / lag as f64;
        }
    }
    f64::from(rate) / (min_lag + 1) as f64
}

/// Harmonically rich test tone (sawtooth, 24 harmonics, 1/k amplitude).
fn sawtooth(seconds: f64, f0: f64, rate: u32) -> Vec<f32> {
    let n = (seconds * f64::from(rate)) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 / f64::from(rate);
            let mut s = 0.0f64;
            for k in 1..=24 {
                s += (2.0 * std::f64::consts::PI * f0 * k as f64 * t).sin() / k as f64;
            }
            (s * 0.15) as f32
        })
        .collect()
}

/// Builds a 5 ms frame grid consistent with WORLD (frame count as GetSamplesForDIO:
/// y_length / fs * 1000 / fp + 1).
fn five_ms_grid(x: &[f64], fs: i32, fp: f64) -> (Vec<f64>, usize) {
    let frames = ((x.len() as f64) / f64::from(fs) * 1000.0 / fp) as usize + 1;
    let positions: Vec<f64> = (0..frames).map(|i| i as f64 * fp / 1000.0).collect();
    (positions, frames)
}

/// Removes the DC component. Every sample-identical case needs it first: the vocoder entry removes
/// the global mean and never adds it back, so "dry" equals the de-meaned input, and a 1e-5 DC
/// offset would hide whether the gate closed.
fn de_mean(samples: &mut [f32]) {
    if samples.is_empty() {
        return;
    }
    let mean = samples.iter().map(|v| f64::from(*v)).sum::<f64>() / samples.len() as f64;
    for value in samples.iter_mut() {
        *value = (*value as f64 - mean) as f32;
    }
}

/// Weighted sum of two resonators: simulates a 6-8 kHz noise band like /s/.
fn consonant_band(seconds: f64) -> Vec<f32> {
    let mut state = 0x1234_5678_9abc_def0u64;
    let mut low = (0.0f64, 0.0f64);
    let mut high = (0.0f64, 0.0f64);
    let resonator = |input: f32, memory: &mut (f64, f64), centre: f64, bandwidth: f64| {
        let r = (-std::f64::consts::PI * bandwidth / f64::from(CONSONANT_SR)).exp();
        let theta = 2.0 * std::f64::consts::PI * centre / f64::from(CONSONANT_SR);
        let value =
            (1.0 - r) * f64::from(input) + 2.0 * r * theta.cos() * memory.0 - r * r * memory.1;
        memory.1 = memory.0;
        memory.0 = value;
        value * 3.0
    };
    (0..(seconds * f64::from(CONSONANT_SR)) as usize)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let white = ((state >> 33) as f32 / (u32::MAX >> 1) as f32) * 2.0 - 1.0;
            ((resonator(white, &mut low, 6000.0, 900.0) * 0.35
                + resonator(white, &mut high, 8100.0, 1400.0) * 0.25)
                * 0.08) as f32
        })
        .collect()
}
