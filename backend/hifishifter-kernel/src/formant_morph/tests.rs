use super::*;

fn peak_abs(input: &[f32]) -> f32 {
    input.iter().fold(0.0_f32, |p, s| p.max(s.abs()))
}

fn default_params(enabled: bool, strength: f64) -> ClipFormantMorph {
    ClipFormantMorph {
        enabled,
        target_f1_hz: 700.0,
        target_f2_hz: 1_400.0,
        strength,
    }
}

#[test]
fn disabled_is_strict_bypass() {
    let input: Vec<f32> = (0..2048).map(|i| (i as f32 * 0.001).sin()).collect();
    let params = default_params(false, 1.0);
    let out = apply_formant_morph_mono(&input, 48_000, &params).unwrap();
    assert_eq!(out, input, "disabled must be byte-identical bypass");
}

#[test]
fn zero_strength_is_strict_bypass() {
    let input: Vec<f32> = (0..2048).map(|i| (i as f32 * 0.001).sin()).collect();
    let params = default_params(true, 0.0);
    let out = apply_formant_morph_mono(&input, 48_000, &params).unwrap();
    assert_eq!(out, input, "strength=0 must be byte-identical bypass");
}

#[test]
fn empty_input_returns_empty() {
    let input: Vec<f32> = vec![];
    let params = default_params(true, 1.0);
    let out = apply_formant_morph_mono(&input, 48_000, &params).unwrap();
    assert!(out.is_empty());
}

#[test]
fn low_sample_rate_is_bypass() {
    let input = vec![0.0; 2048];
    let params = default_params(true, 1.0);
    let out = apply_formant_morph_mono(&input, 4_000, &params).unwrap();
    assert_eq!(out, input);
}

#[test]
fn output_is_finite_and_length_preserving() {
    let input: Vec<f32> = (0..4_096)
        .map(|i| {
            let t = i as f32 / 48_000.0;
            ((2.0 * std::f32::consts::PI * 220.0 * t).sin()) * 0.15
        })
        .collect();
    let params = default_params(true, 0.7);
    let out = apply_formant_morph_mono(&input, 48_000, &params).unwrap();
    assert_eq!(out.len(), input.len());
    for s in &out {
        assert!(s.is_finite(), "output must be finite");
        assert!(s.abs() <= 1.0, "output must be within [-1, 1]");
    }
}

#[test]
fn silent_input_stays_silent() {
    let input = vec![0.0_f32; 4096];
    let params = default_params(true, 1.0);
    let out = apply_formant_morph_mono(&input, 48_000, &params).unwrap();
    assert_eq!(out.len(), input.len());
    let peak = peak_abs(&out);
    assert!(peak < 1.0e-4, "silent input must stay silent, peak={peak}");
}

#[test]
fn interleaved_stereo_matches_length_and_finite() {
    let mono: Vec<f32> = (0..2_048)
        .map(|i| ((i as f32) * 0.03).sin() * 0.1)
        .collect();
    let mut stereo = Vec::with_capacity(mono.len() * 2);
    for &s in &mono {
        stereo.push(s);
        stereo.push(s * 0.95);
    }
    let params = default_params(true, 0.5);
    let out = apply_formant_morph_interleaved(&stereo, 48_000, 2, &params).unwrap();
    assert_eq!(out.len(), stereo.len());
    for s in &out {
        assert!(s.is_finite());
        assert!(s.abs() <= 1.0);
    }
}

#[test]
fn interleaved_zero_channels_is_error() {
    let input = vec![0.0_f32; 8];
    let params = default_params(true, 1.0);
    assert!(apply_formant_morph_interleaved(&input, 48_000, 0, &params).is_err());
}

#[test]
fn vowel_preset_table_returns_known_values() {
    assert_eq!(vowel_formant_preset("a"), Some((800.0, 1_200.0)));
    assert_eq!(vowel_formant_preset("ee"), Some((300.0, 2_300.0)));
    assert!(vowel_formant_preset("xyz").is_none());
}

// ── End-to-end gate tests (the morph must actually move formants) ───────

const TEST_SR: u32 = 48_000;

/// Synthetic steady vowel: a pulse train (F0) through two parallel 2nd-order resonators (F1/F2).
fn synth_vowel(f0: f32, f1: f32, f2: f32, sr: u32, secs: f32) -> Vec<f32> {
    let sr = sr as f32;
    let n = (sr * secs) as usize;
    let period = (sr / f0).round() as usize;
    let r1 = (-(std::f32::consts::PI * 80.0) / sr).exp();
    let t1 = 2.0 * std::f32::consts::PI * f1 / sr;
    let r2 = (-(std::f32::consts::PI * 100.0) / sr).exp();
    let t2 = 2.0 * std::f32::consts::PI * f2 / sr;
    let mut y1 = [0.0_f32; 2];
    let mut y2 = [0.0_f32; 2];
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let x = if i % period == 0 { 1.0 } else { 0.0 };
        let o1 = x + 2.0 * r1 * t1.cos() * y1[0] - r1 * r1 * y1[1];
        y1[1] = y1[0];
        y1[0] = o1;
        let o2 = x + 2.0 * r2 * t2.cos() * y2[0] - r2 * r2 * y2[1];
        y2[1] = y2[0];
        y2[0] = o2;
        out.push((o1 + o2) * 0.15);
    }
    out
}

/// Deterministic LCG white noise.
fn lcg_noise(n: usize) -> Vec<f32> {
    let mut seed = 0xDEADBEEF_u32;
    (0..n)
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 8) as f32 / 16_777_216.0) * 2.0 - 1.0
        })
        .collect()
}

/// Measures (F1, F2) (per-frame median) with exactly the same analysis chain as the DSP.
fn measure_formants(signal: &[f32], sr: u32) -> Option<(f32, f32)> {
    let mut dec = decimator::Decimator::new(sr, ANALYSIS_TARGET_RATE as u32)?;
    let a_rate = dec.analysis_rate();
    let analysis = dec.process(signal);
    let frame_len = (a_rate * ANALYSIS_FRAME_SEC).round() as usize;
    let hop = (a_rate * ANALYSIS_HOP_SEC).round() as usize;
    if analysis.len() < frame_len * 2 {
        return None;
    }
    let mut got: Vec<(f32, f32)> = Vec::new();
    let mut start = 0usize;
    while start + frame_len <= analysis.len() {
        if let Some(l) = lpc::analyze_frame(&analysis[start..start + frame_len], a_rate, LPC_ORDER)
        {
            if let Some(roots) = lpc::poly_roots(&lpc::coeffs_to_monic(&l.coeffs)) {
                let poles = lpc::roots_to_poles(&roots, a_rate);
                if let Some(c) = track::select_f1_f2(&poles, &l.coeffs, a_rate, l.residual_ratio) {
                    got.push((c.f1.freq_hz, c.f2.freq_hz));
                }
            }
        }
        start += hop;
    }
    if got.is_empty() {
        return None;
    }
    let mut f1s: Vec<f32> = got.iter().map(|g| g.0).collect();
    let mut f2s: Vec<f32> = got.iter().map(|g| g.1).collect();
    f1s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    f2s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Some((f1s[f1s.len() / 2], f2s[f2s.len() / 2]))
}

#[test]
fn formant_shift_moves_measured_formants_toward_target() {
    // Source /a/ (F1=800, F2=1200) → target /i/ (300, 2300).
    let input = synth_vowel(150.0, 800.0, 1_200.0, TEST_SR, 0.5);
    let params = ClipFormantMorph {
        enabled: true,
        target_f1_hz: 300.0,
        target_f2_hz: 2_300.0,
        strength: 0.9,
    };
    let out = apply_formant_morph_mono(&input, TEST_SR, &params).unwrap();
    let (in_f1, in_f2) = measure_formants(&input, TEST_SR).expect("输入应可测出共振峰");
    let (out_f1, out_f2) = measure_formants(&out, TEST_SR).expect("输出应可测出共振峰");
    assert!(
        (out_f1 - 300.0).abs() < (in_f1 - 300.0).abs(),
        "F1 必须向目标移动: in={in_f1:.1} out={out_f1:.1}"
    );
    assert!(
        (out_f2 - 2_300.0).abs() < (in_f2 - 2_300.0).abs(),
        "F2 必须向目标移动: in={in_f2:.1} out={out_f2:.1}"
    );
}

/// Regression: the frame-center unit conversion once compared an output-sample offset with
/// the analysis duration in seconds (clamp before divide), pinning the analysis frame index
/// at 0. With a silent lead-in (breath / intro), frame 0 has `voiced = 0`, the gate never
/// opens, and the morph silently turns into passthrough.
#[test]
fn leading_unvoiced_segment_does_not_freeze_formant_tracking() {
    let vowel = synth_vowel(150.0, 800.0, 1_200.0, TEST_SR, 0.5);
    let lead = vec![0.0_f32; TEST_SR as usize / 10]; // 100 ms silent lead-in
    let mut input = lead.clone();
    input.extend_from_slice(&vowel);

    let params = ClipFormantMorph {
        enabled: true,
        target_f1_hz: 300.0,
        target_f2_hz: 2_300.0,
        strength: 0.9,
    };
    let out = apply_formant_morph_mono(&input, TEST_SR, &params).unwrap();
    assert_eq!(out.len(), input.len());

    // Only check formants of the vowel part (skip the silent lead-in).
    let tail = &out[lead.len()..];
    let (in_f1, in_f2) = measure_formants(&vowel, TEST_SR).expect("输入应可测出共振峰");
    let (out_f1, out_f2) = measure_formants(tail, TEST_SR).expect("输出应可测出共振峰");
    assert!(
        (out_f1 - 300.0).abs() < (in_f1 - 300.0).abs(),
        "带无声前导时 F1 仍须向目标移动: in={in_f1:.1} out={out_f1:.1}"
    );
    assert!(
        (out_f2 - 2_300.0).abs() < (in_f2 - 2_300.0).abs(),
        "带无声前导时 F2 仍须向目标移动: in={in_f2:.1} out={out_f2:.1}"
    );
}

#[test]
fn stronger_strength_moves_further() {
    let input = synth_vowel(150.0, 800.0, 1_200.0, TEST_SR, 0.5);
    let mk = |s: f64| ClipFormantMorph {
        enabled: true,
        target_f1_hz: 300.0,
        target_f2_hz: 2_300.0,
        strength: s,
    };
    let dist = |s: f64| -> f32 {
        let out = apply_formant_morph_mono(&input, TEST_SR, &mk(s)).unwrap();
        let (out_f1, _) = measure_formants(&out, TEST_SR).unwrap();
        (out_f1 - 300.0).abs()
    };
    let d1 = dist(0.3);
    let d2 = dist(0.6);
    let d3 = dist(1.0);
    assert!(
        d3 < d2 && d2 < d1,
        "强度越大应离目标越近: d(0.3)={d1:.1} d(0.6)={d2:.1} d(1.0)={d3:.1}"
    );
}

#[test]
fn unvoiced_noise_is_not_amplified() {
    let input = lcg_noise(TEST_SR as usize); // 1 s white noise
    let params = default_params(true, 0.9);
    let out = apply_formant_morph_mono(&input, TEST_SR, &params).unwrap();
    assert_eq!(out.len(), input.len());
    for s in &out {
        assert!(s.is_finite());
    }
    let in_peak = peak_abs(&input);
    let out_peak = peak_abs(&out);
    assert!(
        out_peak <= in_peak * OUTPUT_PEAK_RATIO_LIMIT + 1.0e-3,
        "噪声输入不得放大: in={in_peak} out={out_peak}"
    );
}

#[test]
fn pathological_inputs_stay_bounded() {
    let cases: Vec<Vec<f32>> = vec![
        vec![0.9_f32; 8_192], // DC
        (0..8_192)
            .map(|i| if i % 2 == 0 { 0.8 } else { -0.8 })
            .collect(), // square wave
        (0..513).map(|i| (i as f32 * 0.05).sin() * 0.5).collect(), // very short
    ];
    for input in cases {
        let params = default_params(true, 1.0);
        let out = apply_formant_morph_mono(&input, TEST_SR, &params).unwrap();
        assert_eq!(out.len(), input.len());
        for s in &out {
            assert!(s.is_finite(), "病态输入输出必须有限");
            assert!(s.abs() <= 1.0);
        }
    }
}
