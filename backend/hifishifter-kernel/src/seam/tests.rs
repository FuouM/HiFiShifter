use super::*;

/// 等功率权重在 `t` 的同一处满足 `sin²+cos²=1`。
#[test]
fn equal_power_weights_are_unit_norm() {
    for i in 0..=100 {
        let t = i as f32 / 100.0;
        let (up, down) = (
            ramp(t, FadeShape::EqualPower, true),
            ramp(t, FadeShape::EqualPower, false),
        );
        assert!((up * up + down * down - 1.0).abs() < 1e-6, "t={t}");
    }
}

/// 线性互补权重在 `t` 的同一处和为 1。
#[test]
fn linear_weights_are_complementary() {
    for i in 0..=100 {
        let t = i as f32 / 100.0;
        let (up, down) = (
            ramp(t, FadeShape::Linear, true),
            ramp(t, FadeShape::Linear, false),
        );
        assert!((up + down - 1.0).abs() < 1e-6, "t={t}");
    }
}

/// 相邻两块的窗口在重叠区**严格互补** —— 这是归一化后能精确重建的前提。
///
/// 构造：块长 8、重叠 4。块 A 是 [0,8)、块 B 是 [4,12)（step = 4）。
/// A 的渐出权重应与 B 的渐入权重在同一输出位置上逐点配对。
#[test]
fn adjacent_chunk_windows_are_complementary_in_overlap() {
    let (len, ov) = (8usize, 4usize);
    let mut wa = Vec::new();
    let mut wb = Vec::new();
    chunk_window(len, 0, ov, FadeShape::EqualPower, &mut wa); // 非末块：有渐出
    chunk_window(len, ov, 0, FadeShape::EqualPower, &mut wb); // 非首块：有渐入

    // A 的尾部 [len-ov, len) 对应 B 的头部 [0, ov)
    for i in 0..ov {
        let a = wa[len - ov + i];
        let b = wb[i];
        assert!(
            (a * a + b * b - 1.0).abs() < 1e-5,
            "overlap index {i}: a={a} b={b}"
        );
    }
}

/// 首块无渐入、末块无渐出 —— 否则整条素材会有人为的淡入/淡出包络。
#[test]
fn first_and_last_chunk_have_no_outer_ramp() {
    let mut w = Vec::new();
    chunk_window(16, 0, 4, FadeShape::EqualPower, &mut w);
    assert_eq!(w[0], 1.0, "首块必须在块首即为满权重");
    assert!(w[15] < 0.5, "末块尾部应收敛到 0");

    chunk_window(16, 4, 0, FadeShape::EqualPower, &mut w);
    assert!(w[0] < 0.5, "非首块块首应从 0 渐入");
    assert_eq!(w[15], 1.0, "末块必须在块尾保持满权重");
}

/// 重叠区超过块长时退化为纯交叉淡化，不得 panic、不得出现负长度。
#[test]
fn oversized_overlap_degenerates_without_panic() {
    let mut w = Vec::new();
    chunk_window(4, 10, 10, FadeShape::EqualPower, &mut w);
    assert_eq!(w.len(), 4);
    assert!(w.iter().all(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0));
}

/// 长度 0 不 panic。
#[test]
fn zero_length_window_is_empty() {
    let mut w = vec![9.0];
    chunk_window(0, 0, 0, FadeShape::Linear, &mut w);
    assert!(w.is_empty());
}

/// 叠加而非覆盖：同一位置被两个块贡献时应当**相加**。
#[test]
fn overlap_add_accumulates_instead_of_overwriting() {
    let mut out = vec![0.0f32; 4];
    let mut wsum = vec![0.0f32; 4];
    overlap_add(&mut out, &mut wsum, 0, &[1.0, 1.0], &[1.0, 1.0]);
    overlap_add(&mut out, &mut wsum, 1, &[1.0, 1.0], &[1.0, 1.0]);
    // 位置 1 被两次贡献
    assert_eq!(out, vec![1.0, 2.0, 1.0, 0.0]);
    assert_eq!(wsum, vec![1.0, 2.0, 1.0, 0.0]);
}

/// 越界叠加被截断，不 panic。
#[test]
fn overlap_add_clamps_at_buffer_end() {
    let mut out = vec![0.0f32; 2];
    let mut wsum = vec![0.0f32; 2];
    overlap_add(&mut out, &mut wsum, 1, &[5.0, 6.0, 7.0], &[1.0, 1.0, 1.0]);
    assert_eq!(out, vec![0.0, 5.0]);
}

/// 归一化在权重和近零处置 0 而非 NaN/Inf。
#[test]
fn normalize_by_wsum_handles_empty_coverage() {
    let mut out = vec![5.0f32, 4.0, 6.0];
    let wsum = vec![0.0f32, 2.0, 1e-9];
    normalize_by_wsum(&mut out, &wsum);
    assert_eq!(out[0], 0.0);
    assert_eq!(out[1], 2.0);
    assert_eq!(out[2], 0.0);
}

/// 内容末端与补零/截断的交界处必须收敛到 ≈0（两侧都测）。
///
/// 【为什么是"≈0"而不是"==0"】斜坡是 `(target - i) / n`，在最后一个
/// 保留样本处取到 `1/n`。要求恰好为 0 需要把斜坡挪到 `i+1`，那会改变
/// 既有工程的输出波形。契约是"边界处足够小"，阈值取 1/n 的量级。
#[test]
fn smooth_tail_then_align_lands_on_zero() {
    // 截断：内容比目标长
    let mut out = vec![1.0f32; 250];
    smooth_tail_then_align(&mut out, 200, 50);
    assert_eq!(out.len(), 200);
    assert!(out[199].abs() < 0.03, "截断点必须落在收尾内: {}", out[199]);

    // 补零：内容比目标短
    let mut out2 = vec![1.0f32; 120];
    smooth_tail_then_align(&mut out2, 160, 50);
    assert_eq!(out2.len(), 160);
    assert!(
        out2[119].abs() < 0.03,
        "补零起点必须从 ≈0 开始: {}",
        out2[119]
    );
    assert_eq!(out2[159], 0.0);
}

/// ramp 过短（<2 样本）时不做收尾，但仍须完成长度对齐。
#[test]
fn smooth_tail_then_align_tolerates_tiny_ramp() {
    let mut out = vec![1.0f32; 5];
    smooth_tail_then_align(&mut out, 3, 0);
    assert_eq!(out.len(), 3);

    let mut out2 = vec![1.0f32; 4];
    smooth_tail_then_align(&mut out2, 6, 1);
    assert_eq!(out2.len(), 6);
}

/// NaN / ±Inf 被净化为 0，有限值被夹到 [-1,1]。
#[test]
fn sanitize_removes_non_finite_and_clamps() {
    let mut buf = vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5, 2.0, -3.0];
    sanitize_finite_in_place(&mut buf);
    assert_eq!(buf, vec![0.0, 0.0, 0.0, 0.5, 1.0, -1.0]);
}

/// tail_ramp_samples 按采样率换算，且不溢出。
#[test]
fn tail_ramp_scales_with_sample_rate() {
    assert_eq!(tail_ramp_samples(512, 44_100, 44_100), 1024);
    assert_eq!(tail_ramp_samples(512, 44_100, 48_000), 1116);
    // 极端值不 panic（saturating）
    assert!(tail_ramp_samples(usize::MAX, 1, u32::MAX) > 0);
}

/// 门控平滑：只在**过渡处**产生斜坡，远离边界保持原值，且单调。
#[test]
fn binary_gate_smoothing_ramps_only_at_transitions() {
    let mut gate = vec![1.0f32; 40];
    for g in gate.iter_mut().skip(20) {
        *g = 0.0;
    }
    smooth_binary_gate(&mut gate, 8);

    assert_eq!(gate[0], 1.0, "远离边界必须保持原值");
    assert_eq!(gate[39], 0.0);
    assert!(
        gate.iter().any(|v| *v > 0.0 && *v < 1.0),
        "过渡处必须出现中间值（斜坡）"
    );
    for i in 0..39 {
        assert!(gate[i] >= gate[i + 1] - 1e-6, "斜坡必须单调: i={i}");
    }
}

/// `ramp < 2` 时不产生任何改变（没有可平滑的空间）。
#[test]
fn binary_gate_smoothing_is_a_noop_for_tiny_ramps() {
    let mut gate = vec![1.0f32, 1.0, 0.0, 0.0];
    let before = gate.clone();
    smooth_binary_gate(&mut gate, 1);
    assert_eq!(gate, before);
    smooth_binary_gate(&mut gate, 0);
    assert_eq!(gate, before);
}
