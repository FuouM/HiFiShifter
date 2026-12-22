use super::*;

/// Equal-power weights satisfy `sin^2 + cos^2 = 1` at the same `t`.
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

/// Linear complementary weights sum to 1 at the same `t`.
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

/// Adjacent chunk windows are strictly complementary in the overlap (the precondition of exact
/// reconstruction after normalisation). Setup: chunk length 8, overlap 4; A is [0,8), B is [4,12).
#[test]
fn adjacent_chunk_windows_are_complementary_in_overlap() {
    let (len, ov) = (8usize, 4usize);
    let mut wa = Vec::new();
    let mut wb = Vec::new();
    chunk_window(len, 0, ov, FadeShape::EqualPower, &mut wa); // not the last chunk: fades out
    chunk_window(len, ov, 0, FadeShape::EqualPower, &mut wb); // not the first chunk: fades in

    // The tail [len-ov, len) of A matches the head [0, ov) of B
    for i in 0..ov {
        let a = wa[len - ov + i];
        let b = wb[i];
        assert!(
            (a * a + b * b - 1.0).abs() < 1e-5,
            "overlap index {i}: a={a} b={b}"
        );
    }
}

/// No fade-in on the first chunk and no fade-out on the last (else an artificial envelope).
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

/// An overlap longer than the chunk degrades to a pure crossfade without panic or negative length.
#[test]
fn oversized_overlap_degenerates_without_panic() {
    let mut w = Vec::new();
    chunk_window(4, 10, 10, FadeShape::EqualPower, &mut w);
    assert_eq!(w.len(), 4);
    assert!(w.iter().all(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0));
}

/// Length 0 does not panic.
#[test]
fn zero_length_window_is_empty() {
    let mut w = vec![9.0];
    chunk_window(0, 0, 0, FadeShape::Linear, &mut w);
    assert!(w.is_empty());
}

/// Add rather than overwrite: a position contributed by two chunks accumulates.
#[test]
fn overlap_add_accumulates_instead_of_overwriting() {
    let mut out = vec![0.0f32; 4];
    let mut wsum = vec![0.0f32; 4];
    overlap_add(&mut out, &mut wsum, 0, &[1.0, 1.0], &[1.0, 1.0]);
    overlap_add(&mut out, &mut wsum, 1, &[1.0, 1.0], &[1.0, 1.0]);
    // Position 1 is contributed twice
    assert_eq!(out, vec![1.0, 2.0, 1.0, 0.0]);
    assert_eq!(wsum, vec![1.0, 2.0, 1.0, 0.0]);
}

/// Out-of-range adds are truncated without panic.
#[test]
fn overlap_add_clamps_at_buffer_end() {
    let mut out = vec![0.0f32; 2];
    let mut wsum = vec![0.0f32; 2];
    overlap_add(&mut out, &mut wsum, 1, &[5.0, 6.0, 7.0], &[1.0, 1.0, 1.0]);
    assert_eq!(out, vec![0.0, 5.0]);
}

/// Normalisation yields 0 (not NaN/Inf) where the weight sum is near zero.
#[test]
fn normalize_by_wsum_handles_empty_coverage() {
    let mut out = vec![5.0f32, 4.0, 6.0];
    let wsum = vec![0.0f32, 2.0, 1e-9];
    normalize_by_wsum(&mut out, &wsum);
    assert_eq!(out[0], 0.0);
    assert_eq!(out[1], 2.0);
    assert_eq!(out[2], 0.0);
}

/// The content end must converge to about 0 at the zero-pad/truncate boundary (both sides). The
/// ramp is `(target - i) / n`, so the last kept sample is `1/n`; exactly 0 would shift the ramp and
/// change existing projects' output, so the threshold is of order 1/n.
#[test]
fn smooth_tail_then_align_lands_on_zero() {
    // Truncate: content longer than the target
    let mut out = vec![1.0f32; 250];
    smooth_tail_then_align(&mut out, 200, 50);
    assert_eq!(out.len(), 200);
    assert!(out[199].abs() < 0.03, "截断点必须落在收尾内: {}", out[199]);

    // Zero-pad: content shorter than the target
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

/// A ramp that is too short (< 2 samples) skips the tail but still aligns the length.
#[test]
fn smooth_tail_then_align_tolerates_tiny_ramp() {
    let mut out = vec![1.0f32; 5];
    smooth_tail_then_align(&mut out, 3, 0);
    assert_eq!(out.len(), 3);

    let mut out2 = vec![1.0f32; 4];
    smooth_tail_then_align(&mut out2, 6, 1);
    assert_eq!(out2.len(), 6);
}

/// NaN / +-Inf become 0 and finite values are clamped to [-1,1].
#[test]
fn sanitize_removes_non_finite_and_clamps() {
    let mut buf = vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5, 2.0, -3.0];
    sanitize_finite_in_place(&mut buf);
    assert_eq!(buf, vec![0.0, 0.0, 0.0, 0.5, 1.0, -1.0]);
}

/// tail_ramp_samples scales with the sample rate and does not overflow.
#[test]
fn tail_ramp_scales_with_sample_rate() {
    assert_eq!(tail_ramp_samples(512, 44_100, 44_100), 1024);
    assert_eq!(tail_ramp_samples(512, 44_100, 48_000), 1116);
    // Extreme values do not panic (saturating)
    assert!(tail_ramp_samples(usize::MAX, 1, u32::MAX) > 0);
}

/// Gate smoothing ramps only at transitions, keeps the original value away from the boundary and
/// is monotonic.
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

/// `ramp < 2` changes nothing (no room to smooth).
#[test]
fn binary_gate_smoothing_is_a_noop_for_tiny_ramps() {
    let mut gate = vec![1.0f32, 1.0, 0.0, 0.0];
    let before = gate.clone();
    smooth_binary_gate(&mut gate, 1);
    assert_eq!(gate, before);
    smooth_binary_gate(&mut gate, 0);
    assert_eq!(gate, before);
}
