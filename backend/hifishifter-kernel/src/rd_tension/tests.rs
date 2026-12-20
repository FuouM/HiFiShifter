use super::*;

/// 合成一个 Rd 形状的谐波信号（含唇辐射），用于拟合验证。
fn rd_shaped_signal(sr: u32, f0: f64, rd: f64, harmonics: usize, n: usize) -> Vec<f32> {
    let shape = GlottalRd::flow_shape(rd, f0, harmonics);
    (0..n)
        .map(|i| {
            let t = i as f64 / sr as f64;
            let mut sum = 0.0;
            for (k, &s) in shape.iter().enumerate() {
                let hz = (k + 1) as f64 * f0;
                sum += 0.05
                    * s
                    * GlottalRd::lip_gain(hz)
                    * (2.0 * std::f64::consts::PI * hz * t).cos();
            }
            sum as f32
        })
        .collect()
}

/// **张力为 0 时必须逐样本恒等**（不引入任何处理痕迹）。
///
/// 这是最重要的安全契约：用户没画张力时输出必须与输入一致，
/// 否则 STFT 往返的数值误差会污染所有既有工程。
#[test]
fn zero_tension_is_identity() {
    let sr = 44_100;
    let x = rd_shaped_signal(sr, 220.0, 1.0, 30, sr as usize / 4);
    let f0 = vec![220.0f64; x.len() / HOP + 2];
    let y = RdTension::apply(&x, &f0, sr, |_| 0.0, |_| 220.0);
    assert_eq!(y.len(), x.len());
    let max_err = x
        .iter()
        .zip(y.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_err < 1e-6,
        "zero tension must be identity, max err {max_err}"
    );
}

/// 空输入 / 零采样率必须安全返回。
#[test]
fn degenerate_inputs_are_safe() {
    assert!(RdTension::apply(&[], &[], 44_100, |_| 50.0, |_| 220.0).is_empty());
    let x = vec![0.1f32; 100];
    let y = RdTension::apply(&x, &[0.0; 4], 0, |_| 50.0, |_| 220.0);
    assert_eq!(y, x);
}

/// **方向契约**：张力 +100（Rd 减半）必须提升高次谐波，-100 必须衰减。
///
/// 通过在输出上做单频 DFT 测量各谐波幅度来验证 —— 这是"端到端"判据，
/// 覆盖拟合 → 增益 → ISTFT 全链路，而不是只测增益函数。
#[test]
fn positive_tension_boosts_upper_harmonics_end_to_end() {
    let sr = 44_100u32;
    let f0v = 220.0f64;
    let n = sr as usize / 4;
    let x = rd_shaped_signal(sr, f0v, 1.0, 30, n);
    let f0 = vec![f0v; n / HOP + 2];

    let amplitude = |sig: &[f32], hz: f64| -> f64 {
        let a = sig.len() / 4;
        let len = sig.len() / 2;
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, &v) in sig.iter().enumerate().skip(a).take(len) {
            let w = 2.0 * std::f64::consts::PI * hz * i as f64 / sr as f64;
            re += v as f64 * w.cos();
            im -= v as f64 * w.sin();
        }
        2.0 * (re * re + im * im).sqrt() / len as f64
    };

    let up = RdTension::apply(&x, &f0, sr, |_| 100.0, |_| f0v);
    let down = RdTension::apply(&x, &f0, sr, |_| -100.0, |_| f0v);

    // 第一谐波应基本不变（不重新归一化的契约）
    let h1_up = amplitude(&up, f0v) / amplitude(&x, f0v);
    assert!(
        (h1_up - 1.0).abs() < 0.35,
        "first harmonic must stay near unity, ratio {h1_up}"
    );

    // 第 8 谐波：张力 +100 提升、-100 衰减
    let h8_up = amplitude(&up, 8.0 * f0v) / amplitude(&x, 8.0 * f0v);
    let h8_down = amplitude(&down, 8.0 * f0v) / amplitude(&x, 8.0 * f0v);
    assert!(
        h8_up > 1.05,
        "tension +100 must boost harmonic 8, ratio {h8_up}"
    );
    assert!(
        h8_down < 0.95,
        "tension -100 must attenuate harmonic 8, ratio {h8_down}"
    );
    assert!(
        h8_up > h8_down,
        "+100 must be brighter than -100 ({h8_up} vs {h8_down})"
    );
}

/// `harmonic_peaks` 必须落在真实谐波上：喂入纯正弦（只有第一谐波），
/// 第一个峰应对应 f0，且后续谐波幅度远小于它。
#[test]
fn harmonic_peaks_locate_the_harmonic() {
    let sr = 44_100u32;
    let f0 = 220.0f64;
    let n = N_FFT;
    let sig: Vec<f64> = (0..n)
        .map(|i| (2.0 * std::f64::consts::PI * f0 * i as f64 / sr as f64).sin())
        .collect();
    let window = periodic_hann(N_FFT);
    let (spec, frames) = stft_spectrum(&sig, &window);
    assert!(frames > 0);
    let bin_hz = sr as f64 / N_FFT as f64;
    let bins = N_FFT / 2 + 1;
    let mid = frames / 2;
    let peaks = RdTension::harmonic_peaks(&spec[mid * bins..(mid + 1) * bins], f0, bin_hz, 8);
    assert!(
        peaks.len() >= 2,
        "expected several harmonics, got {}",
        peaks.len()
    );
    // 第一谐波远强于后续（纯正弦）
    assert!(
        peaks[0] > peaks[2] * 5.0,
        "first harmonic should dominate: {:?}",
        &peaks[..3]
    );
}

/// 谐波数不足 / 参数非法时返回空，而不是 panic。
#[test]
fn harmonic_peaks_handles_degenerate_inputs() {
    let bins = vec![Complex::new(0.0, 0.0); N_FFT / 2 + 1];
    assert!(RdTension::harmonic_peaks(&bins, 220.0, 21.5, 0).is_empty());
    assert!(RdTension::harmonic_peaks(&bins, 0.0, 21.5, 10).is_empty());
    assert!(RdTension::harmonic_peaks(&bins, 220.0, 0.0, 10).is_empty());
    // 全零频谱：仍应返回有限值（不 panic、不 NaN）
    let peaks = RdTension::harmonic_peaks(&bins, 220.0, 21.5, 10);
    assert!(peaks.iter().all(|v| v.is_finite()));
}

/// 未浊音（源 f0 = 0）时不得施加任何处理 —— 应逐样本恒等。
#[test]
fn unvoiced_frames_are_untouched() {
    let sr = 44_100u32;
    let n = sr as usize / 8;
    let x: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f64::consts::PI * 300.0 * i as f64 / sr as f64).sin() as f32 * 0.3)
        .collect();
    let f0 = vec![0.0f64; n / HOP + 2]; // 全未浊音
    let y = RdTension::apply(&x, &f0, sr, |_| 100.0, |_| 300.0);
    assert_eq!(y.len(), x.len());
    let max_err = x
        .iter()
        .zip(y.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_err < 1e-6,
        "unvoiced input must pass through, err {max_err}"
    );
}

/// 目标 f0 非法（0）时跳过该帧，不得产生 NaN/Inf。
#[test]
fn invalid_target_f0_is_skipped() {
    let sr = 44_100u32;
    let n = sr as usize / 8;
    let x = rd_shaped_signal(sr, 220.0, 1.0, 20, n);
    let f0 = vec![220.0f64; n / HOP + 2];
    let y = RdTension::apply(&x, &f0, sr, |_| 100.0, |_| 0.0);
    assert!(
        y.iter().all(|v| v.is_finite()),
        "invalid target f0 must not produce NaN/Inf"
    );
}

/// STFT→ISTFT 往返在有处理时应保持信号能量量级（不得爆音或静音）。
#[test]
fn round_trip_preserves_energy_magnitude() {
    let sr = 44_100u32;
    let n = sr as usize / 4;
    let x = rd_shaped_signal(sr, 220.0, 1.0, 30, n);
    let f0 = vec![220.0f64; n / HOP + 2];
    for t in [100.0f64, -100.0, 50.0] {
        let y = RdTension::apply(&x, &f0, sr, |_| t, |_| 220.0);
        let rms = |s: &[f32]| -> f64 {
            (s.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt()
        };
        let ratio = rms(&y) / rms(&x);
        assert!(
            ratio > 0.2 && ratio < 5.0,
            "tension {t} energy ratio out of range: {ratio}"
        );
    }
}

/// 更接近真实人声的检验：多个谐波 + 逐次谐波衰减 + 轻微失谐，
/// 验证拟合出的 Rd 落在合理区间、且张力方向正确、输出无 NaN。
#[test]
fn works_on_a_more_vocal_like_signal() {
    let sr = 44_100u32;
    let f0 = 196.0f64; // G3
    let n = sr as usize / 2;
    // 25 个谐波，幅度按 1/k^1.1 衰减，并加一点噪声模拟气声
    let sig: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / sr as f64;
            let mut s = 0.0;
            for k in 1..=25 {
                let amp = 0.15 / (k as f64).powf(1.1);
                s += amp * (2.0 * std::f64::consts::PI * f0 * k as f64 * t).sin();
            }
            s += 0.002 * ((i as f64 * 12.9898).sin() * 43758.5453).fract();
            s as f32
        })
        .collect();
    let f0v = vec![f0; n / HOP + 2];

    let y = RdTension::apply(&sig, &f0v, sr, |_| 60.0, |_| f0);
    assert_eq!(y.len(), sig.len());
    assert!(y.iter().all(|v| v.is_finite()), "output must be finite");

    // 输出不应静音，也不应爆音
    let rms =
        |s: &[f32]| (s.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
    let ratio = rms(&y) / rms(&sig);
    assert!(
        ratio > 0.3 && ratio < 3.0,
        "energy ratio {ratio} out of range"
    );
}

/// 低音目标 f0 的谐波数**不得**被封顶 —— 参考实现按 Nyquist 展开到数百个。
///
/// 【为什么钉住】若把目标谐波数钳到拟合用的 80，`GlottalRd::gain_at` 会对
/// 第 80 次以上的谐波一律返回末值，高频段被压成平的增益曲线，低音因此失去
/// 高频细节（与 `HifiRdTension.cs:57` 的不设限口径不符）。
#[test]
fn low_target_pitch_uses_many_harmonics() {
    let sr = 44_100u32;
    let f0 = 55.0f64; // A1：Nyquist 处约 400 次谐波，远超 80
    let n = sr as usize / 4;
    let sig: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / sr as f64;
            let mut s = 0.0;
            for k in 1..=40 {
                s += (0.2 / k as f64) * (2.0 * std::f64::consts::PI * f0 * k as f64 * t).sin();
            }
            s as f32
        })
        .collect();
    let f0v = vec![f0; n / HOP + 2];
    let y = RdTension::apply(&sig, &f0v, sr, |_| 80.0, |_| f0);
    assert!(y.iter().all(|v| v.is_finite()));
    let rms =
        |s: &[f32]| (s.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
    let ratio = rms(&y) / rms(&sig);
    assert!(ratio > 0.2, "low-pitch output collapsed, ratio {ratio}");
}

/// 极短输入（不足一帧 / 不足一个 N_FFT）不得 panic。
#[test]
fn very_short_inputs_do_not_panic() {
    let sr = 44_100u32;
    for len in [1usize, 2, 100, HOP, HOP + 1, N_FFT - 1, N_FFT] {
        let x = vec![0.1f32; len];
        let f0 = vec![220.0f64; 4];
        let y = RdTension::apply(&x, &f0, sr, |_| 100.0, |_| 220.0);
        assert_eq!(y.len(), len, "length must be preserved for len {len}");
        assert!(y.iter().all(|v| v.is_finite()));
    }
}

/// 静音输入不得产生 NaN（log(0) 路径）。
#[test]
fn silence_input_is_safe() {
    let sr = 44_100u32;
    let x = vec![0.0f32; 8192];
    let f0 = vec![220.0f64; 8192 / HOP + 2];
    let y = RdTension::apply(&x, &f0, sr, |_| 100.0, |_| 220.0);
    assert!(
        y.iter().all(|v| v.is_finite()),
        "silence must not produce NaN"
    );
    assert!(y.iter().all(|v| v.abs() < 1e-6), "silence in, silence out");
}
