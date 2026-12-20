use super::*;

const SR: f32 = 11_025.0;

/// Synthesizes a steady-state vowel: a pulse train (F0) through two second-order resonators in
/// **parallel** (Klatt parallel form). Parallel summing puts spectral peaks near each resonator's
/// poles (a cascade would shift them through the product response).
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
        // Resonator 1
        let o1 = x + 2.0 * r1 * t1.cos() * y1[0] - r1 * r1 * y1[1];
        y1[1] = y1[0];
        y1[0] = o1;
        // Resonator 2 (independent excitation = parallel)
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

/// Deterministic (LCG) white noise excites two parallel resonators: a textbook AR model whose
/// poles LPC should recover exactly in theory.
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
        // LCG -> white noise in [-1, 1)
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
    // For a textbook AR model (white-noise excitation), LPC poles should land within 10% of the
    // truth.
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
    // Take one frame from mid-signal (avoid the onset transient)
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
    // Root 1.2 (unstable) and 0.5 at angle 1 rad +- conjugate (a stable conjugate pair)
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
    // Tiny bandwidth -> the radius may be >= 1 and must be clamped into the stable domain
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
