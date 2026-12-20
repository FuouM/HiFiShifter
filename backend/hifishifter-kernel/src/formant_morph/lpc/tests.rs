use super::*;

const SR: f32 = 11_025.0;

/// 合成稳态元音：脉冲串（F0）经两个二阶共振器**并联**求和（Klatt 并联式）。
/// 并联求和的谱峰位于各共振器极点附近（级联式会因乘积响应使峰位偏移）。
fn synth_vowel(f0: f32, f1: f32, f2: f32, sr: f32, secs: f32) -> Vec<f32> {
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
        // 共振器 1
        let o1 = x + 2.0 * r1 * t1.cos() * y1[0] - r1 * r1 * y1[1];
        y1[1] = y1[0];
        y1[0] = o1;
        // 共振器 2（独立激励 = 并联）
        let o2 = x + 2.0 * r2 * t2.cos() * y2[0] - r2 * r2 * y2[1];
        y2[1] = y2[0];
        y2[0] = o2;
        out.push((o1 + o2) * 0.15);
    }
    out
}

#[test]
fn poly_roots_recovers_known_polynomial() {
    // (z - 0.5)(z - (0.3+0.4i))(z - (0.3-0.4i)) = z^3 - 1.1 z^2 + 0.55 z - 0.125
    let coeffs = [-0.125_f32, 0.55, -1.1, 1.0];
    let roots = poly_roots(&coeffs).unwrap();
    assert_eq!(roots.len(), 3);
    let mut real_parts: Vec<f32> = roots.iter().map(|z| z.re).collect();
    real_parts.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert!((real_parts[0] - 0.3).abs() < 1.0e-4, "got {real_parts:?}");
    assert!((real_parts[1] - 0.3).abs() < 1.0e-4, "got {real_parts:?}");
    assert!((real_parts[2] - 0.5).abs() < 1.0e-4, "got {real_parts:?}");
}

#[test]
fn poly_roots_rejects_non_monic_or_degenerate() {
    assert!(poly_roots(&[1.0, 0.5]).is_none(), "最高次必须为 1");
    assert!(poly_roots(&[]).is_none());
}

/// 白噪声（LCG 确定性）激励两个并联共振器：教科书式 AR 模型，
/// LPC 理论上应精确恢复极点。
fn synth_ar(f1: f32, f2: f32, sr: f32, secs: f32) -> Vec<f32> {
    let n = (sr * secs) as usize;
    let r1 = (-(std::f32::consts::PI * 80.0) / sr).exp();
    let t1 = 2.0 * std::f32::consts::PI * f1 / sr;
    let r2 = (-(std::f32::consts::PI * 100.0) / sr).exp();
    let t2 = 2.0 * std::f32::consts::PI * f2 / sr;
    let mut y1 = [0.0_f32; 2];
    let mut y2 = [0.0_f32; 2];
    let mut seed = 0x12345678_u32;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        // LCG → [-1, 1) 白噪声
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let x = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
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

#[test]
fn levinson_durbin_recovers_ar_poles() {
    // 教科书式 AR 模型（白噪声激励）下，LPC 极点应落在真值 10% 以内。
    let signal = synth_ar(800.0, 1_200.0, SR, 0.3);
    let frame_len = (SR * 0.025) as usize;
    let start = signal.len() / 2;
    let lpc =
        analyze_frame(&signal[start..start + frame_len], SR, 12).expect("AR frame must analyze");
    let poles = roots_to_poles(&poly_roots(&coeffs_to_monic(&lpc.coeffs)).unwrap(), SR);
    let nearest = |target: f32| -> f32 {
        poles
            .pairs
            .iter()
            .map(|p| p.freq_hz)
            .fold(f32::INFINITY, |best, f| {
                if (f - target).abs() < (best - target).abs() {
                    f
                } else {
                    best
                }
            })
    };
    let got_f1 = nearest(800.0);
    let got_f2 = nearest(1_200.0);
    assert!((got_f1 - 800.0).abs() / 800.0 < 0.10, "F1 {got_f1:.1}");
    assert!((got_f2 - 1_200.0).abs() / 1_200.0 < 0.10, "F2 {got_f2:.1}");
}

#[test]
fn levinson_durbin_recovers_synth_vowel_formants() {
    let f1_true = 800.0_f32;
    let f2_true = 1_200.0_f32;
    let signal = synth_vowel(150.0, f1_true, f2_true, SR, 0.3);
    let frame_len = (SR * 0.025) as usize;
    // 取信号中段一帧（避开起振暂态）
    let start = signal.len() / 2;
    let frame = &signal[start..start + frame_len];
    let lpc = analyze_frame(frame, SR, 12).expect("voiced frame must analyze");
    let poles = roots_to_poles(&poly_roots(&coeffs_to_monic(&lpc.coeffs)).unwrap(), SR);

    let nearest = |target: f32| -> f32 {
        poles
            .pairs
            .iter()
            .map(|p| p.freq_hz)
            .fold(f32::INFINITY, |best, f| {
                if (f - target).abs() < (best - target).abs() {
                    f
                } else {
                    best
                }
            })
    };
    let got_f1 = nearest(f1_true);
    let got_f2 = nearest(f2_true);
    assert!(
        (got_f1 - f1_true).abs() / f1_true < 0.08,
        "F1 estimate {got_f1:.1} too far from {f1_true}"
    );
    assert!(
        (got_f2 - f2_true).abs() / f2_true < 0.08,
        "F2 estimate {got_f2:.1} too far from {f2_true}"
    );
}

#[test]
fn residual_ratio_is_small_for_voiced_frame() {
    let signal = synth_vowel(150.0, 800.0, 1_200.0, SR, 0.3);
    let frame_len = (SR * 0.025) as usize;
    let start = signal.len() / 2;
    let lpc = analyze_frame(&signal[start..start + frame_len], SR, 12).unwrap();
    assert!(
        lpc.residual_ratio < 0.2,
        "全极点模型应拟合良好，residual_ratio={}",
        lpc.residual_ratio
    );
}

#[test]
fn poles_to_coeffs_roundtrip() {
    let sr = SR;
    let pairs = [
        Pole {
            freq_hz: 800.0,
            bandwidth_hz: 80.0,
            radius: (-(std::f32::consts::PI * 80.0) / sr).exp(),
        },
        Pole {
            freq_hz: 1_200.0,
            bandwidth_hz: 120.0,
            radius: (-(std::f32::consts::PI * 120.0) / sr).exp(),
        },
    ];
    let coeffs = poles_to_coeffs(&pairs, &[], sr);
    assert_eq!(coeffs.len(), 5, "两对共轭极点 → 4 阶多项式");
    let poles = roots_to_poles(&poly_roots(&coeffs).unwrap(), sr);
    assert_eq!(poles.pairs.len(), 2);
    assert!(
        (poles.pairs[0].freq_hz - 800.0).abs() < 1.0,
        "got {:?}",
        poles.pairs
    );
    assert!(
        (poles.pairs[1].freq_hz - 1_200.0).abs() < 1.0,
        "got {:?}",
        poles.pairs
    );
    assert!((poles.pairs[0].bandwidth_hz - 80.0).abs() < 1.0);
    assert!((poles.pairs[1].bandwidth_hz - 120.0).abs() < 1.0);
}

#[test]
fn roots_to_poles_drops_unstable_roots() {
    // 根 1.2（不稳定）与 0.5∠1rad ± 共轭（稳定共轭对）
    let angle = 1.0_f32;
    let radius = 0.5_f32;
    let roots = vec![
        Complex32::new(1.2, 0.0),
        Complex32::new(radius * angle.cos(), radius * angle.sin()),
        Complex32::new(radius * angle.cos(), -radius * angle.sin()),
    ];
    let poles = roots_to_poles(&roots, SR);
    assert_eq!(poles.pairs.len(), 1, "不稳定根必须被丢弃");
    assert!(poles.real_roots.is_empty());
    assert!((poles.pairs[0].freq_hz - SR * angle / (2.0 * std::f32::consts::PI)).abs() < 1.0);
    assert!((poles.pairs[0].radius - radius).abs() < 1.0e-5);
}

#[test]
fn analyze_frame_returns_none_on_silence() {
    let frame = vec![0.0_f32; 256];
    assert!(analyze_frame(&frame, SR, 12).is_none());
    let nan_frame = vec![f32::NAN; 256];
    assert!(analyze_frame(&nan_frame, SR, 12).is_none());
}

#[test]
fn poles_to_coeffs_clamps_unstable_radius() {
    // 带宽极小 → 半径可能 >= 1，必须被 clamp 到稳定域
    let pairs = [Pole {
        freq_hz: 500.0,
        bandwidth_hz: 0.0,
        radius: 1.0,
    }];
    let coeffs = poles_to_coeffs(&pairs, &[], SR);
    let roots = poly_roots(&coeffs).unwrap();
    for z in roots {
        assert!(z.norm() < 1.0, "重建极点必须稳定，|z|={}", z.norm());
    }
}
