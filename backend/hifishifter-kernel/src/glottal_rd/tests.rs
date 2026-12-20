use super::*;

/// LF 频谱在若干 (rd, f0, freq) 上必须是有限正值。
#[test]
fn lf_spectrum_is_finite_and_positive() {
    for &rd in &[0.1f64, 0.5, 1.0, 2.0, 2.9] {
        for &f0 in &[80.0f64, 220.0, 500.0] {
            let freq: Vec<f64> = (1..=20).map(|k| k as f64 * f0).collect();
            let s = LfModel::spectrum(LfModel::from_rd(rd, 1.0 / f0, 1.0), &freq);
            assert_eq!(s.len(), freq.len());
            for (i, &v) in s.iter().enumerate() {
                assert!(
                    v.is_finite() && v >= 0.0,
                    "rd={rd} f0={f0} harmonic {} gave {v}",
                    i + 1
                );
            }
        }
    }
}

/// `TenseRd`：+100 减半、-100 翻倍，并钳在 [0.02, 3.0]。
#[test]
fn tense_rd_halves_and_doubles() {
    assert!((GlottalRd::tense_rd(1.0, 100.0) - 0.5).abs() < 1e-12);
    assert!((GlottalRd::tense_rd(1.0, -100.0) - 2.0).abs() < 1e-12);
    assert!((GlottalRd::tense_rd(1.0, 0.0) - 1.0).abs() < 1e-12);
    // 钳制
    assert!((GlottalRd::tense_rd(2.0, 100.0) - 1.0).abs() < 1e-12);
    assert_eq!(GlottalRd::tense_rd(0.001, 100.0), GlottalRd::MIN_RD);
    assert_eq!(GlottalRd::tense_rd(100.0, -100.0), GlottalRd::MAX_RD);
}

/// **不重新归一化的契约**：任何 Rd 变化下第一谐波增益恒为 1。
///
/// 这是张力不改变感知响度的基础；若第一谐波被一起缩放，调张力会听到响度漂移。
#[test]
fn gains_keep_first_harmonic_at_unity() {
    for &(rd, rd2) in &[(1.0f64, 0.5f64), (1.0, 2.0), (0.5, 1.5), (2.5, 0.3)] {
        let g = GlottalRd::gains(rd, rd2, 220.0, 40);
        assert!(
            (g[0] - 1.0).abs() < 1e-9,
            "first harmonic must stay 1.0 for rd={rd}->{rd2}, got {}",
            g[0]
        );
    }
}

/// 张力为正（Rd 减小）时，高次谐波必须被**提升**（更亮）；
/// 张力为负时被衰减。这是张力的方向契约。
#[test]
fn positive_tension_boosts_upper_harmonics() {
    let up = GlottalRd::gains(1.0, GlottalRd::tense_rd(1.0, 100.0), 220.0, 40);
    assert!(
        up[9] > 1.0,
        "tension +100 must boost harmonic 10, got {}",
        up[9]
    );
    let down = GlottalRd::gains(1.0, GlottalRd::tense_rd(1.0, -100.0), 220.0, 40);
    assert!(
        down[9] < 1.0,
        "tension -100 must attenuate harmonic 10, got {}",
        down[9]
    );
}

/// `Fit` 必须能从已知 Rd 生成的谐波幅度还原出该 Rd。
#[test]
fn fit_recovers_known_rd() {
    let f0 = 220.0;
    for &rd in &[0.4f64, 1.0, 1.8, 2.6] {
        let shape = GlottalRd::flow_shape(rd, f0, 40);
        // 造出"经唇辐射后的观测幅度"
        let amps: Vec<f64> = shape
            .iter()
            .enumerate()
            .map(|(k, &v)| v * GlottalRd::lip_gain((k + 1) as f64 * f0))
            .collect();
        let fitted = GlottalRd::fit(&amps, f0);
        assert!(
            (fitted - rd).abs() < 0.35,
            "fit({rd}) returned {fitted} (tolerance 0.35)"
        );
    }
}

/// 谐波不足时 `Fit` 返回中性 1.0，而不是 panic 或荒谬值。
#[test]
fn fit_with_too_few_harmonics_is_neutral() {
    assert_eq!(GlottalRd::fit(&[], 220.0), 1.0);
    assert_eq!(GlottalRd::fit(&[1.0], 220.0), 1.0);
    assert_eq!(GlottalRd::fit(&[1.0, 0.5], 0.0), 1.0);
}

/// `Smooth`：未浊音帧由邻近浊音帧填充；全未浊音 → 1.0。
#[test]
fn smooth_fills_unvoiced_frames() {
    let rd = vec![0.5, 0.0, 0.0, 2.0];
    let voiced = vec![true, false, false, true];
    let out = GlottalRd::smooth(&rd, &voiced, 1);
    assert!((out[0] - 0.5).abs() < 1e-9);
    assert!((out[3] - 2.0).abs() < 1e-9);
    // 中间两帧线性插值
    assert!((out[1] - 1.0).abs() < 1e-6, "got {}", out[1]);
    assert!((out[2] - 1.5).abs() < 1e-6, "got {}", out[2]);

    let none_voiced = vec![false; 4];
    let out = GlottalRd::smooth(&rd, &none_voiced, 3);
    assert!(out.iter().all(|&v| (v - 1.0).abs() < 1e-12));
}

/// 滑动平均窗必须真的平滑掉逐帧抖动。
#[test]
fn smooth_window_reduces_jitter() {
    let rd: Vec<f64> = (0..64)
        .map(|i| if i % 2 == 0 { 0.5 } else { 2.5 })
        .collect();
    let voiced = vec![true; 64];
    let out = GlottalRd::smooth(&rd, &voiced, 9);
    let min = out.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = out.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    assert!(
        max - min < 1.5,
        "smoothing did not reduce jitter: range {min}..{max}"
    );
}

/// `GainAt`：第一谐波以下为 1；谐波之间对数线性；末谐波以上取末值。
#[test]
fn gain_at_interpolates_between_harmonics() {
    let gains = vec![1.0, 2.0, 4.0, 8.0];
    let f0 = 100.0;
    // 第一谐波以下恒 1
    assert!((GlottalRd::gain_at(&gains, f0, 50.0) - 1.0).abs() < 1e-12);
    // 恰在谐波上
    assert!((GlottalRd::gain_at(&gains, f0, 200.0) - 2.0).abs() < 1e-9);
    // 谐波之间：1→2 的对数中点 = sqrt(2)
    let mid = GlottalRd::gain_at(&gains, f0, 150.0);
    assert!((mid - 2.0f64.sqrt()).abs() < 1e-9, "got {mid}");
    // 末谐波以上取末值
    assert!((GlottalRd::gain_at(&gains, f0, 100_000.0) - 8.0).abs() < 1e-12);
    // 空/非法输入 → 1
    assert!((GlottalRd::gain_at(&[], f0, 200.0) - 1.0).abs() < 1e-12);
    assert!((GlottalRd::gain_at(&gains, 0.0, 200.0) - 1.0).abs() < 1e-12);
}

/// 唇辐射增益随频率单调上升。
#[test]
fn lip_gain_is_monotonic_increasing() {
    let mut prev = 0.0;
    for hz in [50.0f64, 200.0, 1000.0, 4000.0, 8000.0] {
        let g = GlottalRd::lip_gain(hz);
        assert!(g > prev, "lip_gain not increasing at {hz}: {g} <= {prev}");
        assert!(g.is_finite() && g > 0.0);
        prev = g;
    }
}
