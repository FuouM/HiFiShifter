use super::*;

const SR: f32 = 48_000.0;

/// One conjugate pole pair -> second-order all-pole coefficients a[1..=2]
/// (A(z) = 1 - 2r*cos(theta)*z^-1 + r^2*z^-2).
fn coeffs_of_pole(freq: f32, bw: f32, sr: f32) -> Vec<f32> {
    let r = (-(std::f32::consts::PI * bw) / sr).exp();
    let theta = 2.0 * std::f32::consts::PI * freq / sr;
    vec![-2.0 * r * theta.cos(), r * r]
}

#[test]
fn moved_pole_interpolates_by_strength() {
    assert!((moved_pole_freq(800.0, 300.0, 0.0) - 800.0).abs() < 1e-5);
    assert!((moved_pole_freq(800.0, 300.0, 1.0) - 300.0).abs() < 1e-5);
    assert!((moved_pole_freq(800.0, 300.0, 0.9) - 350.0).abs() < 1e-4);
}

#[test]
fn h_ratio_peaks_at_moved_formant() {
    // Original pole 800 Hz -> target 300 Hz: H has a positive peak at 300 Hz and a negative
    // valley at 800 Hz
    let orig = coeffs_of_pole(800.0, 80.0, SR);
    let target = coeffs_of_pole(300.0, 80.0, SR);
    let fft_size = 2048;
    let h = h_ratio_db(&orig, &target, fft_size, SR, SR);
    assert_eq!(h.len(), fft_size / 2 + 1);
    let bin_of = |f: f32| (f / (SR / fft_size as f32)).round() as usize;
    let h_at = |f: f32| h[bin_of(f)];
    assert!(
        h_at(300.0) > 3.0,
        "目标位置应为正峰，got {} dB",
        h_at(300.0)
    );
    assert!(h_at(800.0) < -3.0, "原位置应为负谷，got {} dB", h_at(800.0));
    // Away from both poles (2 kHz) the response should be near identity (inside the pole skirt,
    // e.g. 50 Hz, it changes with the formant shift, which is physically correct and not asserted)
    assert!(
        h_at(2_000.0).abs() < 8.0,
        "远离极点处应接近恒等，got {} dB",
        h_at(2_000.0)
    );
}

#[test]
fn h_ratio_is_clamped() {
    // Target pole bandwidth 1 Hz -> peak gain far above 24 dB, must be limited
    let orig = vec![0.0_f32, 0.0]; // A = 1 (flat)
    let target = coeffs_of_pole(1_000.0, 1.0, SR);
    let h = h_ratio_db(&orig, &target, 2048, SR, SR);
    for (i, v) in h.iter().enumerate() {
        assert!(v.abs() <= H_LIMIT_DB + 0.1, "bin {i} 超限: {v}");
    }
}

#[test]
fn gate_attack_release_smoothing() {
    let mut gate = VoicingGate::new();
    // Rising: must not arrive in one step
    let first = gate.advance(1.0, 0.01);
    assert!(first > 0.0 && first < 1.0, "attack 应渐进，got {first}");
    for _ in 0..50 {
        gate.advance(1.0, 0.01);
    }
    assert!((gate.advance(1.0, 0.01) - 1.0).abs() < 1.0e-3, "应收敛到 1");
    // Falling: release is slower
    let mut g2 = VoicingGate::new();
    for _ in 0..50 {
        g2.advance(1.0, 0.01);
    }
    let down1 = g2.advance(0.0, 0.01);
    let down2 = g2.advance(0.0, 0.01);
    assert!(down1 < 1.0 && down1 > down2, "release 应渐进下降");
    // The decay after one release step should be smaller than the advance of one attack step
    // (0.01/ATTACK)
    assert!(
        down1 > 1.0 - 0.01 / GATE_ATTACK_SEC,
        "release 应慢于 attack，down1={down1}"
    );
}

#[test]
fn match_frame_energy_clamps_gain() {
    let dry = vec![0.1_f32; 1000];
    let rms = |x: &[f32]| (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
    // 1.5x: inside the clamp range -> fully aligned
    let mut wet_mild: Vec<f32> = dry.iter().map(|s| s * 1.5).collect();
    match_frame_energy(&dry, &mut wet_mild);
    assert!(
        (rms(&wet_mild) / rms(&dry) - 1.0).abs() < 0.05,
        "1.5× 应被完全对齐"
    );
    // 10x: needs 0.1 gain -> clamped to RMS_MATCH_MIN, ending at 5x
    let mut wet_loud: Vec<f32> = dry.iter().map(|s| s * 10.0).collect();
    match_frame_energy(&dry, &mut wet_loud);
    let ratio = rms(&wet_loud) / rms(&dry);
    assert!(
        (ratio - 10.0 * RMS_MATCH_MIN).abs() < 0.1,
        "增益必须被 clamp 到 {RMS_MATCH_MIN}，got ratio={ratio}"
    );
    // 0.01x: needs 100x gain -> clamped to 2.0, ending at 0.02x
    let mut wet_quiet: Vec<f32> = dry.iter().map(|s| s * 0.01).collect();
    match_frame_energy(&dry, &mut wet_quiet);
    let ratio = rms(&wet_quiet) / rms(&dry);
    assert!(
        (ratio - 0.01 * RMS_MATCH_MAX).abs() < 0.001,
        "增益必须被 clamp 到 {RMS_MATCH_MAX}，got ratio={ratio}"
    );
}

#[test]
fn soft_limit_bounds_output() {
    let input = vec![0.1_f32; 100];
    let mut out = vec![5.0_f32; 100];
    soft_limit(&mut out, &input);
    for s in &out {
        assert!(s.is_finite());
        assert!(s.abs() <= 1.0, "软限幅后必须 < 1，got {s}");
    }
    let out_peak = out.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
    let in_peak = 0.1_f32;
    assert!(
        out_peak <= in_peak * 1.6 + 1.0e-4,
        "峰值不得超过输入 × 1.6，got {out_peak}"
    );
    // A normal signal is unaffected (peak within the global limit and the knee)
    let loud_input = vec![0.6_f32; 100];
    let mut normal: Vec<f32> = (-50..50).map(|i| i as f32 / 100.0).collect();
    let before = normal.clone();
    soft_limit(&mut normal, &loud_input);
    assert_eq!(normal, before, "低于膝点的样本必须原样保留");
}
