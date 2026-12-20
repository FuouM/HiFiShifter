use super::*;

const N_FFT: usize = 2048;
const HOP: usize = 512;

/// 构造 `[1, 2, bins, frames]` 布局的**复数**掩码。
///
/// 【为什么必须用这个辅助函数】布局是「实部整块 + 虚部整块」，
/// 直接 `vec![1.0; 2*bins*frames]` 意味着实部与虚部**都是 1**，
/// 即掩码 `1 + 1i` —— 那是幅度 ×√2、相位 +45°，**不是恒等**。
/// 恒等掩码必须是 `(re=1, im=0)`。
fn complex_mask(bins: usize, frames: usize, re: f32, im: f32) -> Vec<f32> {
    let mut m = vec![0.0f32; 2 * bins * frames];
    for k in 0..bins * frames {
        m[k] = re;
        m[bins * frames + k] = im;
    }
    m
}

/// 恒等掩码必须**逐样本**还原原信号。
///
/// 这是 STFT/ISTFT 配对的正确性判据：加窗、零填充、居中与窗平方和归一化
/// 四者只要有一处错位，往返就会有偏差或整体缩放。
#[test]
fn identity_mask_reconstructs_the_signal() {
    let window = periodic_hann(N_FFT);
    // 混合正弦，避开 DC/Nyquist 边界
    let n = 20_000;
    let x: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / 44_100.0;
            (0.3 * (2.0 * std::f64::consts::PI * 440.0 * t).sin()
                + 0.2 * (2.0 * std::f64::consts::PI * 1330.0 * t).sin()) as f32
        })
        .collect();

    let sep = stft_mask_input(&x, N_FFT, HOP, &window).unwrap();
    let mask = complex_mask(sep.bins, sep.frames, 1.0, 0.0);
    let y = istft_with_mask(&sep, &mask, N_FFT, HOP, &window).unwrap();

    assert_eq!(y.len(), x.len());
    let max_err = x
        .iter()
        .zip(y.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        max_err < 1e-4,
        "identity mask must reconstruct the signal, max err {max_err}"
    );
}

/// 零掩码必须产出静音（不得残留原信号）。
#[test]
fn zero_mask_produces_silence() {
    let window = periodic_hann(N_FFT);
    let x: Vec<f32> = (0..8192).map(|i| (i as f32 * 0.01).sin()).collect();
    let sep = stft_mask_input(&x, N_FFT, HOP, &window).unwrap();
    let mask = complex_mask(sep.bins, sep.frames, 0.0, 0.0);
    let y = istft_with_mask(&sep, &mask, N_FFT, HOP, &window).unwrap();
    assert!(
        y.iter().all(|v| v.abs() < 1e-6),
        "zero mask must silence the output"
    );
}

/// 帧数必须是 `SEGMENT_FRAMES` 的整数倍（网络硬性要求）。
#[test]
fn frames_are_a_multiple_of_segment_frames() {
    for &n in &[0usize, 1, 100, 512, 2048, 8192, 44_100, 100_000] {
        let (frames, _left, length) = align_frames(n, HOP);
        assert_eq!(
            frames % SEGMENT_FRAMES,
            0,
            "n={n} gave {frames} frames (length={length}), not a multiple of {SEGMENT_FRAMES}"
        );
    }
}

/// 居中填充必须对齐到 hop 的整数倍，且长度足够容纳所有帧。
#[test]
fn padding_is_hop_aligned_and_covers_all_frames() {
    for &n in &[0usize, 1, 512, 8192, 44_100] {
        let (frames, left, length) = align_frames(n, HOP);
        assert_eq!(left % HOP, 0, "left padding must be hop-aligned (n={n})");
        assert!(length >= n, "padded length must cover the signal (n={n})");
        // 最后一帧的右端不得越过 padded 缓冲
        assert!(
            (frames - 1) * HOP + N_FFT <= length + N_FFT,
            "last frame overruns the buffer (n={n})"
        );
    }
}

/// 退化输入不得 panic：极短、空、以及不足一帧。
#[test]
fn degenerate_inputs_are_safe() {
    let window = periodic_hann(N_FFT);
    for &n in &[0usize, 1, 2, 511, 512] {
        let x = vec![0.1f32; n];
        let r = separate(&x, N_FFT, HOP, &window, |inp| Ok(vec![1.0f32; inp.len()]));
        let y = r.unwrap();
        assert_eq!(y.len(), n, "length must be preserved for n={n}");
        assert!(y.iter().all(|v| v.is_finite()));
    }
}

/// 参数非法必须报错，而不是静默产出错位音频。
#[test]
fn invalid_params_are_rejected() {
    let window = periodic_hann(N_FFT);
    let x = vec![0.1f32; 4096];
    // 窗长不符
    assert!(stft_mask_input(&x, N_FFT, HOP, &window[..100]).is_err());
    // hop = 0
    assert!(stft_mask_input(&x, N_FFT, 0, &window).is_err());
    // n_fft = 0
    assert!(stft_mask_input(&x, 0, HOP, &[]).is_err());
    // 非 2 的幂
    assert!(stft_mask_input(&x, 1000, HOP, &vec![1.0; 1000]).is_err());

    // mask 形状不符
    let sep = stft_mask_input(&x, N_FFT, HOP, &window).unwrap();
    assert!(istft_with_mask(&sep, &[1.0f32; 10], N_FFT, HOP, &window).is_err());
}

/// 掩码只影响幅度时，输出应落在合理范围内（不得爆音）。
#[test]
fn half_gain_mask_halves_the_amplitude() {
    let window = periodic_hann(N_FFT);
    let n = 16_384;
    let x: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 44_100.0).sin() as f32 * 0.5)
        .collect();
    let sep = stft_mask_input(&x, N_FFT, HOP, &window).unwrap();
    let mask = complex_mask(sep.bins, sep.frames, 0.5, 0.0);
    let y = istft_with_mask(&sep, &mask, N_FFT, HOP, &window).unwrap();

    let rms =
        |s: &[f32]| (s.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt();
    let ratio = rms(&y) / rms(&x);
    assert!(
        (ratio - 0.5).abs() < 0.02,
        "0.5 mask should halve amplitude, got ratio {ratio}"
    );
}

/// 常量掩码走 `separate` 的完整路径，验证闭包装配无误。
#[test]
fn separate_with_constant_mask_matches_direct_call() {
    let window = periodic_hann(N_FFT);
    let n = 8192;
    let x: Vec<f32> = (0..n).map(|i| ((i as f32) * 0.02).sin() * 0.4).collect();
    let y = separate(&x, N_FFT, HOP, &window, |inp| {
        assert_eq!(inp.len() % 2, 0);
        // 输入布局是 [1,2,bins,frames] 展平 ⇒ 一半实部、一半虚部
        let half = inp.len() / 2;
        let mut m = vec![0.0f32; inp.len()];
        for k in 0..half {
            m[k] = 0.25;
        }
        Ok(m)
    })
    .unwrap();
    assert_eq!(y.len(), n);

    let sep = stft_mask_input(&x, N_FFT, HOP, &window).unwrap();
    let direct = istft_with_mask(
        &sep,
        &complex_mask(sep.bins, sep.frames, 0.25, 0.0),
        N_FFT,
        HOP,
        &window,
    )
    .unwrap();
    assert_eq!(y, direct);
}
