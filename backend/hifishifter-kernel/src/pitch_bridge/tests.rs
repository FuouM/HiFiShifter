use super::*;

/// u ↔ 偏移必须严格互逆，且速率取绝对值（倒放的负速率不改变坐标域）。
#[test]
fn the_take_time_domain_round_trips() {
    for rate in [1.0, 0.5, 2.0, -1.5] {
        for offset in [0.0, 0.25, 3.5] {
            let u = offset_to_take_u(offset, rate);
            assert!((take_u_to_offset(u, rate) - offset).abs() < 1e-12);
        }
    }
    // 非法速率按 1 处理，而不是产生 NaN/0。
    assert_eq!(offset_to_take_u(2.0, 0.0), 2.0);
    assert_eq!(offset_to_take_u(2.0, f64::NAN), 2.0);
}

/// 采样在点之间插值，在区间外保持端点值（不是 0）。
#[test]
fn sampling_interpolates_and_holds_the_ends() {
    let points = [EnvelopePoint::new(1.0, 2.0), EnvelopePoint::new(3.0, 6.0)];
    assert_eq!(sample_envelope(&points, 0.5), 2.0, "首点之前 hold");
    assert_eq!(sample_envelope(&points, 2.0), 4.0);
    assert_eq!(sample_envelope(&points, 9.0), 6.0, "末点之后 hold");
    assert_eq!(sample_envelope(&[], 1.0), 0.0, "没有包络 = 不改音高");
}

/// 全零曲线不产生任何断点（保持宿主原状，不写空包络）。
#[test]
fn a_flat_default_curve_produces_no_points() {
    let offsets = vec![0.0_f32; 64];
    assert!(build_take_pitch_points(&offsets, 5.0, 1.0, 1.0).is_empty());
}

/// 平坦非零曲线压成恰好两个端点，且换到 u 域（端点 = 0 与 长度×速率）。
#[test]
fn a_flat_non_zero_curve_becomes_two_endpoints_in_take_time() {
    let offsets = vec![2.0_f32; 32];
    let points = build_take_pitch_points(&offsets, 5.0, 1.0, 2.0);
    assert_eq!(points.len(), 2, "{points:?}");
    assert!((points[0].time - 0.0).abs() < 1e-12);
    assert!((points[1].time - 2.0).abs() < 1e-12, "u_end = 1.0s × 2.0");
    assert!((points[0].value - 2.0).abs() < 1e-9);
    assert!((points[1].value - 2.0).abs() < 1e-9);
}

/// 斜坡只保留折点：点数远小于帧数，且首末值正确。
#[test]
fn a_ramp_is_reduced_to_its_corners() {
    let offsets: Vec<f32> = (0..200).map(|index| index as f32 * 0.01).collect();
    let points = build_take_pitch_points(&offsets, 5.0, 1.0, 1.0);
    assert!(points.len() <= 3, "斜坡不该逐帧写点：{}", points.len());
    assert!((points[0].value - 0.0).abs() < 0.03);
    assert!((points[points.len() - 1].value - 1.99).abs() < 0.03);
}

// ─── 断点精简（弦斜率窗口实现） ──────────────────────────────────────

/// 直接求值的朴素参考实现：与弦斜率窗口版**逐点同判据**，只是每个候选都
/// 从头复扫中间样本（平方）。它钉住"线性化不改语义"这件事 —— 窗口版与它
/// 的差异只允许来自浮点舍入，任何构造出的曲线都不得给出不同的断点序列。
fn simplify_breakpoints_reference(
    samples: &[(f64, f64)],
    range_start: f64,
    range_end: f64,
    default_value: f64,
    tolerance: f64,
) -> Vec<(f64, f64)> {
    if samples.is_empty() || range_end <= range_start {
        return Vec::new();
    }
    if samples
        .iter()
        .all(|(_, value)| (value - default_value).abs() <= tolerance)
    {
        return Vec::new();
    }
    if samples.len() == 1 {
        let value = samples[0].1;
        let first = samples[0].0.clamp(range_start, range_end);
        return vec![(first, value), (range_end, value)];
    }
    {
        let (t0, v0) = samples[0];
        let (tn, vn) = samples[samples.len() - 1];
        let span = tn - t0;
        let slope = if span > 1e-12 { (vn - v0) / span } else { 0.0 };
        let mut flat = true;
        let mut linear = true;
        for (t, v) in samples.iter() {
            if (v - v0).abs() > tolerance {
                flat = false;
            }
            if (v - (v0 + slope * (t - t0))).abs() > tolerance {
                linear = false;
            }
            if !flat && !linear {
                break;
            }
        }
        if flat || linear {
            let first_t = t0.max(range_start);
            let last_t = range_end.max(first_t);
            return vec![
                (first_t, v0 + slope * (first_t - t0)),
                (last_t, v0 + slope * (last_t - t0)),
            ];
        }
    }
    let value_at = |t: f64| -> f64 {
        let index = samples.partition_point(|sample| sample.0 < t);
        if index == 0 {
            return samples[0].1;
        }
        if index >= samples.len() {
            return samples[samples.len() - 1].1;
        }
        let (t0, v0) = samples[index - 1];
        let (t1, v1) = samples[index];
        if (t1 - t0).abs() < 1e-12 {
            return v0;
        }
        let fraction = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
        v0 + (v1 - v0) * fraction
    };
    let line_fits = |a: usize, f: usize| -> bool {
        let (ta, va) = samples[a];
        let (tf, vf) = samples[f];
        let span = tf - ta;
        if span <= 1e-12 {
            return (vf - va).abs() <= tolerance;
        }
        let slope = (vf - va) / span;
        samples[a + 1..f]
            .iter()
            .all(|(t, v)| (v - (va + slope * (t - ta))).abs() <= tolerance)
    };
    let mut out: Vec<(f64, f64)> = Vec::new();
    let push_point = |t: f64, v: f64, out: &mut Vec<(f64, f64)>| {
        if let Some(last) = out.last_mut() {
            if (last.0 - t).abs() <= 1e-9 {
                last.1 = v;
                return;
            }
        }
        out.push((t, v));
    };
    let first_t = samples[0].0.max(range_start);
    push_point(first_t, value_at(first_t), &mut out);
    let mut anchor = 0usize;
    loop {
        let mut f = anchor + 1;
        let mut farthest = anchor + 1;
        while f < samples.len() {
            if line_fits(anchor, f) {
                farthest = f;
                f += 1;
            } else {
                break;
            }
        }
        let (t, v) = samples[farthest];
        push_point(t, v, &mut out);
        anchor = farthest;
        if anchor + 1 >= samples.len() {
            break;
        }
    }
    let end_v = value_at(range_end);
    if let Some(last) = out.last_mut() {
        if (last.1 - end_v).abs() <= tolerance {
            last.0 = range_end;
            last.1 = end_v;
        } else {
            push_point(range_end, end_v, &mut out);
        }
    } else {
        push_point(range_end, end_v, &mut out);
    }
    out
}

/// 确定性伪随机（无外部依赖）：足够搅动出各种折线形态，且每次运行一致。
fn noise_sequence(length: usize, seed: u64) -> Vec<f64> {
    let mut state = seed | 1;
    (0..length)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let unit = ((state >> 11) & ((1u64 << 53) - 1)) as f64 / (1u64 << 53) as f64;
            (unit - 0.5) * 2.0
        })
        .collect()
}

/// 窗口版必须与直接求值版给出**相同**的断点序列：随机折线（各种长度/容差）、
/// 长直线接折点（曾经的平方路径）、重复时间戳与时间倒退（畸形输入）都要一致。
#[test]
fn the_slope_window_simplifier_matches_direct_evaluation() {
    let cases: Vec<Vec<(f64, f64)>> = {
        let mut cases = Vec::new();
        // 随机折线：长度 × 种子 × 容差都扫一遍。
        for length in [2usize, 3, 8, 64, 257] {
            for seed in [1u64, 7, 12345, 0xDEADBEEF] {
                let noise = noise_sequence(length * 2, seed);
                let samples: Vec<(f64, f64)> = (0..length)
                    .map(|i| {
                        (
                            i as f64 * 0.005,
                            // 大幅值：让相邻点的差远超容差，逼出折点。
                            noise[i * 2] * 8.0,
                        )
                    })
                    .collect();
                cases.push(samples);
                let gentle: Vec<(f64, f64)> = (0..length)
                    .map(|i| (i as f64 * 0.005, noise[i * 2 + 1] * 0.02))
                    .collect();
                cases.push(gentle);
            }
        }
        // 长直线段接折点（一段滑音接颤音的形态）：曾经的平方路径。
        let bent: Vec<(f64, f64)> = (0..4000usize)
            .map(|i| {
                let t = i as f64 * 0.005;
                let v = if t < 15.0 {
                    t / 15.0
                } else {
                    1.0 + (t - 15.0).sin() * 0.5
                };
                (t, v)
            })
            .collect();
        cases.push(bent);
        // 重复时间戳（畸形）：同刻不同值、同刻同值各一组。
        cases.push(vec![
            (0.0, 1.0),
            (0.0, 1.0 + 0.02),
            (0.0, 2.0),
            (0.01, 3.0),
            (0.02, 0.5),
        ]);
        cases.push(vec![(0.0, 1.0), (0.0, 1.0), (0.005, 1.0), (0.01, 2.0)]);
        // 时间倒退（畸形）。
        cases.push(vec![(0.02, 1.0), (0.01, 2.0), (0.005, 0.5), (0.03, 1.5)]);
        cases
    };
    for samples in &cases {
        for tolerance in [0.02, 0.005, 1e-4] {
            let windowed = simplify_breakpoints(samples, 0.0, 10.0, 0.0, tolerance);
            let reference = simplify_breakpoints_reference(samples, 0.0, 10.0, 0.0, tolerance);
            assert_eq!(
                windowed, reference,
                "容差 {tolerance} 下与直接求值不一致：{samples:?}"
            );
        }
    }
}

// ─── 未识别帧填充 ───────────────────────────────────────────────────────

fn policy(fill: UnvoicedFill, max_bridge_frames: usize) -> UnvoicedFillPolicy {
    UnvoicedFillPolicy {
        frame_period_ms: 5.0,
        max_bridge_frames,
        max_bridge_span_semitones: MAX_BRIDGE_SPAN_SEMITONES,
        ramp_frames: 0,
        silence_peak: SILENCE_PEAK,
        fill,
    }
}

/// 把"变量名 → 值"对当环境变量用（`with_env_overrides` 的注入版）。
fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_string())
    }
}

/// `Zero` 是回归开关：输出必须与输入逐元素相同（含 0）。
#[test]
fn zero_policy_reproduces_the_input_verbatim() {
    let offsets = [12.0f32, 0.0, 0.0, 7.0];
    let voiced = [true, false, false, true];
    let energy = [1.0f32, 1.0, 1.0, 1.0];
    let out = fill_unvoiced_offsets(
        &offsets,
        &voiced,
        Some(&energy),
        &policy(UnvoicedFill::Zero, 1),
    );
    assert_eq!(out, offsets.to_vec());
}

/// 全 voiced ⇒ 恒等（填充是恒等变换，不是"平滑"）。
#[test]
fn an_all_voiced_curve_is_untouched() {
    let offsets = [0.0f32, 2.0, 0.0];
    let voiced = [true; 3];
    assert_eq!(
        fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6)),
        offsets.to_vec()
    );
}

/// 全 unvoiced ⇒ 恒等（没有可填的来源，不能凭空造值）。
#[test]
fn an_all_unvoiced_curve_is_untouched() {
    let offsets = [0.0f32, 1.0, 2.0];
    let voiced = [false; 3];
    assert_eq!(
        fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6)),
        offsets.to_vec()
    );
}

/// 段首：只有右侧有依据 ⇒ hold 后值。
#[test]
fn a_leading_unvoiced_run_holds_the_first_voiced_value() {
    let offsets = [0.0f32, 0.0, 0.0, 5.0, 6.0];
    let voiced = [false, false, false, true, true];
    assert_eq!(
        fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6)),
        vec![5.0, 5.0, 5.0, 5.0, 6.0]
    );
}

/// 段尾：只有左侧有依据 ⇒ hold 前值。
#[test]
fn a_trailing_unvoiced_run_holds_the_last_voiced_value() {
    let offsets = [5.0f32, 6.0, 0.0, 0.0];
    let voiced = [true, true, false, false];
    assert_eq!(
        fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6)),
        vec![5.0, 6.0, 6.0, 6.0]
    );
}

/// 间隙长度**正好等于**阈值 ⇒ 插值（阈值是"≤"，不是"<"）。
#[test]
fn a_gap_exactly_at_the_threshold_is_interpolated() {
    let offsets = [2.0f32, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 2));
    assert!((out[1] - 7.0 / 3.0).abs() < 1e-6, "{out:?}");
    assert!((out[2] - 8.0 / 3.0).abs() < 1e-6, "{out:?}");
}

/// 间隙比阈值长一帧 ⇒ 走长间隙规则（hold）。
#[test]
fn a_gap_one_frame_past_the_threshold_holds() {
    let offsets = [2.0f32, 0.0, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 2));
    assert_eq!(&out[1..4], &[2.0, 2.0, 2.0]);
}

/// 插值不得改写两端的有声帧，且中间严格单调。
#[test]
fn interpolation_never_touches_the_bounding_frames() {
    let offsets = [2.0f32, 0.0, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 4));
    assert_eq!(out[0], 2.0, "左端点不动");
    assert_eq!(out[4], 3.0, "右端点不动");
    assert!(out[1] < out[2] && out[2] < out[3], "{out:?}");
    assert!(out[1] > 2.0 && out[3] < 3.0, "严格夹在两端之间：{out:?}");
}

/// 两端异号 ⇒ hold，绝不造出穿过 0 的中间值。
#[test]
fn a_sign_flip_gap_holds_instead_of_crossing_zero() {
    let offsets = [12.0f32, 0.0, 0.0, -5.0];
    let voiced = [true, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6));
    assert_eq!(&out[1..3], &[12.0, 12.0], "{out:?}");
}

/// 差值超过跨度上限 ⇒ hold（哪怕间隙很短）。
#[test]
fn a_large_span_gap_holds() {
    let offsets = [12.0f32, 0.0, 0.0, 7.0];
    let voiced = [true, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6));
    assert_eq!(&out[1..3], &[12.0, 12.0], "{out:?}");
}

/// 长**静音**间隙插值：听不见，但消掉了落在下一句起音上的阶跃。
#[test]
fn a_silent_long_gap_is_interpolated() {
    let offsets = [2.0f32, 0.0, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, false, true];
    let energy = [0.5f32, 0.0001, 0.0002, 0.0003, 0.5];
    let out = fill_unvoiced_offsets(
        &offsets,
        &voiced,
        Some(&energy),
        &policy(UnvoicedFill::Bridge, 1),
    );
    assert!((out[1] - 2.25).abs() < 1e-6, "{out:?}");
    assert!((out[2] - 2.5).abs() < 1e-6, "{out:?}");
    assert!((out[3] - 2.75).abs() < 1e-6, "{out:?}");
}

/// 长**可闻**间隙 hold：插值会让辅音被移调到中间调。
#[test]
fn a_loud_long_gap_holds() {
    let offsets = [2.0f32, 0.0, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, false, true];
    let energy = [0.5f32, 0.4, 0.0, 0.0, 0.5];
    let out = fill_unvoiced_offsets(
        &offsets,
        &voiced,
        Some(&energy),
        &policy(UnvoicedFill::Bridge, 1),
    );
    assert_eq!(&out[1..4], &[2.0, 2.0, 2.0], "{out:?}");
}

/// **缺失的能量 ≠ 静音**：`None` 必须走 hold，不能走插值。
///
/// 【为什么这条最容易写错】"没有电平数据"看起来像"电平是 0"，而 0 低于静音门
/// ⇒ 判成静音 ⇒ 插值。于是"未知"被悄悄翻译成"确定的静音"，一条本该 hold 的
/// 长间隙开始凭空造中间调。
#[test]
fn missing_energy_is_not_treated_as_silence() {
    let offsets = [2.0f32, 0.0, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 1));
    assert_eq!(&out[1..4], &[2.0, 2.0, 2.0], "{out:?}");
    // 电平比窗口短同样是"不知道"。
    let short = [0.0f32, 0.0];
    let out = fill_unvoiced_offsets(
        &offsets,
        &voiced,
        Some(&short),
        &policy(UnvoicedFill::Bridge, 1),
    );
    assert_eq!(
        &out[1..4],
        &[2.0, 2.0, 2.0],
        "短电平表不得被当成静音：{out:?}"
    );
}

/// 用户主动画成 0 的**有声**帧必须原样保留 —— 那是用户的意思，不是"没有音高"。
#[test]
fn a_user_zero_frame_is_never_filled() {
    let offsets = [3.0f32, 0.0, 0.0, 2.0];
    let voiced = [true, true, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6));
    assert_eq!(out[1], 0.0, "用户画的 0 被改写：{out:?}");
    assert!((out[2] - 1.0).abs() < 1e-6, "{out:?}");
    assert_eq!(out[3], 2.0);
}

/// `Dry`：长可闻间隙 hold **0**，与渲染端"无 F0 有能量 ⇒ 干声"对齐。
#[test]
fn dry_policy_holds_zero_inside_a_long_audible_gap() {
    let offsets = [3.0f32, 0.0, 0.0, 0.0, 4.0];
    let voiced = [true, false, false, false, true];
    let energy = [0.5f32, 0.4, 0.4, 0.4, 0.5];
    let out = fill_unvoiced_offsets(
        &offsets,
        &voiced,
        Some(&energy),
        &policy(UnvoicedFill::Dry, 1),
    );
    assert_eq!(&out[1..4], &[0.0, 0.0, 0.0], "{out:?}");

    // 带斜坡时尾部爬到右侧值（`to` 是下一帧 voiced 的实际值）。
    let mut ramped = policy(UnvoicedFill::Dry, 1);
    ramped.ramp_frames = 2;
    let out = fill_unvoiced_offsets(&offsets, &voiced, Some(&energy), &ramped);
    assert_eq!(out[1], 0.0, "{out:?}");
    assert!((out[2] - 2.0).abs() < 1e-6, "{out:?}");
    assert!((out[3] - 4.0).abs() < 1e-6, "{out:?}");
}

/// 斜坡长度只改"过渡多长"，不改断点预算（线性段仍被压成两端点）。
#[test]
fn ramp_frames_does_not_change_the_point_count() {
    // frames 0..10 voiced 0；10..30 unvoiced 且可闻（hold 前值 0）；
    // 30..40 voiced 12 ⇒ 一个阶跃。ramp=4 把它磨成 4 帧线性。
    let mut offsets = vec![0.0f32; 40];
    for slot in offsets.iter_mut().skip(30) {
        *slot = 12.0;
    }
    let mut voiced = vec![true; 40];
    for slot in voiced.iter_mut().take(30).skip(10) {
        *slot = false;
    }
    let energy = vec![0.4f32; 40];
    let count = |ramp: usize| {
        let mut tuned = policy(UnvoicedFill::Bridge, 1);
        tuned.ramp_frames = ramp;
        let filled = fill_unvoiced_offsets(&offsets, &voiced, Some(&energy), &tuned);
        build_take_pitch_points(&filled, 5.0, 0.2, 1.0).len()
    };
    assert_eq!(count(0), count(4), "线性斜坡不该增加断点");
}

/// 四个常量的取值只能靠听 ⇒ 环境变量 A/B 钩子必须真的能改到它们。
#[test]
fn the_environment_can_switch_the_policy_and_its_thresholds() {
    let base = UnvoicedFillPolicy::for_frame_period(UnvoicedFill::Bridge, 5.0);
    assert_eq!(base.max_bridge_frames, 6, "30 ms ÷ 5 ms = 6 帧");
    let tuned = base.with_overrides_from(env(&[
        ("HIFISHIFTER_TAKE_PITCH_UNVOICED", "dry"),
        ("HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS", "120"),
        ("HIFISHIFTER_TAKE_PITCH_RAMP_FRAMES", "4"),
        ("HIFISHIFTER_TAKE_PITCH_SILENCE_PEAK", "0.01"),
    ]));
    assert_eq!(tuned.fill, UnvoicedFill::Dry);
    assert_eq!(tuned.max_bridge_frames, 24, "120 ms ÷ 5 ms = 24 帧");
    assert_eq!(tuned.ramp_frames, 4);
    assert!((tuned.silence_peak - 0.01).abs() < 1e-9);
    // 0 毫秒是合法值：禁用插值（等价于纯 hold）。
    let off = base.with_overrides_from(env(&[("HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS", "0")]));
    assert_eq!(off.max_bridge_frames, 0);
}

/// 解析不了的值**保持原值**，不做部分覆盖。
#[test]
fn an_unparsable_override_keeps_the_default() {
    let base = UnvoicedFillPolicy::for_frame_period(UnvoicedFill::Bridge, 5.0);
    let tuned = base.with_overrides_from(env(&[
        ("HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS", "not-a-number"),
        ("HIFISHIFTER_TAKE_PITCH_RAMP_FRAMES", "-3"),
        ("HIFISHIFTER_TAKE_PITCH_SILENCE_PEAK", "NaN"),
        ("HIFISHIFTER_TAKE_PITCH_UNVOICED", "smooth-ish"),
    ]));
    assert_eq!(tuned.max_bridge_frames, base.max_bridge_frames);
    assert_eq!(tuned.ramp_frames, base.ramp_frames);
    assert_eq!(tuned.silence_peak, base.silence_peak);
    assert_eq!(tuned.fill, UnvoicedFill::Bridge, "非法档位回退默认");
}

/// 配置里存的是名字，两个方向必须互逆（否则"存 dry、读回 bridge"）。
#[test]
fn the_policy_names_round_trip_through_the_loose_parser() {
    for fill in [
        UnvoicedFill::Zero,
        UnvoicedFill::Hold,
        UnvoicedFill::Bridge,
        UnvoicedFill::Dry,
    ] {
        assert_eq!(UnvoicedFill::from_name(fill.as_name()), fill);
    }
    assert_eq!(UnvoicedFill::from_name("  DRY "), UnvoicedFill::Dry);
    assert_eq!(UnvoicedFill::from_name(""), UnvoicedFill::Bridge);
    assert_eq!(UnvoicedFill::from_name("bogus"), UnvoicedFill::Bridge);
}
