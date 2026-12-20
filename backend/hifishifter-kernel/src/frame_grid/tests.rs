use super::*;

/// 【本模块存在的理由】`0.5026 s × 200 = 100.52`：最近的是 101，不晚于它的是 100。
/// 组装侧取 101；读侧若取 100，整条曲线就早了一帧。
#[test]
fn a_time_maps_to_the_nearest_frame_not_the_one_before_it() {
    assert_eq!(frame_at_time(0.5026, 5.0), 101);
    assert_eq!(frame_at_time(0.5023, 5.0), 100);
    // 不钉"正好半帧"的行为：`0.5025 × 200` 在二进制里落在 100.4999…，
    // 断言它等于 101 只是在赌浮点表示，不是在设计。
}

/// 帧号与时刻互逆到半帧以内，且再映射一次仍是同一帧（幂等）。
#[test]
fn frame_and_time_round_trip_within_half_a_frame() {
    for fp in [5.0_f64, 10.0, 2.5] {
        let half = fp / 2000.0;
        for step in 0..200 {
            let sec = step as f64 * 0.0137;
            let frame = frame_at_time(sec, fp);
            let back = time_at_frame(frame, fp);
            assert!(
                (back - sec).abs() <= half + 1e-12,
                "fp={fp} sec={sec} frame={frame} back={back}"
            );
            assert_eq!(frame_at_time(back, fp), frame, "fp={fp} sec={sec}");
        }
    }
}

/// 片段窗口必须等于组装侧写进去的那几帧：起点 `round`、长度 `round`。
#[test]
fn a_clip_window_is_exactly_what_the_writer_wrote() {
    let fp = 5.0;
    // 起点 1.0026 s ⇒ 帧 201（不是 200）；长度 1.0 s ⇒ 200 帧（不是 201）。
    let (start, end) = clip_frame_window(1.0026, 1.0, fp);
    assert_eq!(start, 201);
    assert_eq!(end - start, 200);
    // 长度 1.0023 s ⇒ `round` 200、`ceil` 201：读侧多读的那一帧不属于本片段。
    assert_eq!(frame_count_for_length(1.0023, fp), 200);
}

/// 非零时长**至少占一帧**：片段的起点永远落在某一帧的半帧以内，那一帧就是它的
/// 第一帧。只有零时长才不占帧。
#[test]
fn a_non_zero_length_always_occupies_at_least_one_frame() {
    // 4 样本 @44.1kHz = 0.09 ms，远短于 5 ms 一帧 —— 真机现场就是这种极短区间。
    let four_samples = 4.0 / 44_100.0;
    assert_eq!(frame_count_for_length(four_samples, 5.0), 1);
    let (start, end) = clip_frame_window(0.0, four_samples, 5.0);
    assert_eq!((start, end), (0, 1));
    assert_eq!(frame_count_for_length(0.0, 5.0), 0, "零时长不占帧");
    assert_eq!(frame_count_for_length(-1.0, 5.0), 0);
}

/// 覆盖起点永远不晚于定位起点（`floor ≤ round`）。
#[test]
fn the_covering_span_starts_at_or_before_the_placement_start() {
    let fp = 5.0;
    for step in 0..50 {
        let start_sec = step as f64 * 0.0131;
        let length_sec = 0.37 + step as f64 * 0.0043;
        let (a, _) = clip_frame_window(start_sec, length_sec, fp);
        let (c, _) = frame_span_covering(start_sec, start_sec + length_sec, fp);
        assert!(c <= a, "covering start {c} > placement {a}");
    }
}

/// 【为什么清空范围要用 [`clip_frame_cover`] 而不是 [`frame_span_covering`]】
/// 覆盖终点由 `ceil((s+L)·k)` 算出，而 `(s+L)` 在浮点里**不等于** `s·k + L·k`：
/// 两端各差半帧时，覆盖终点可能比定位终点少一帧 —— 清空就会留下片段自己最后
/// 一帧的残渣。并集窗口把两条都兜住。
#[test]
fn the_cover_window_contains_both_the_placement_and_the_covering_window() {
    let fp = 5.0;
    for step in 0..200 {
        let start_sec = step as f64 * 0.0131;
        let length_sec = 0.37 + step as f64 * 0.0043;
        let (a, b) = clip_frame_window(start_sec, length_sec, fp);
        let (c, d) = frame_span_covering(start_sec, start_sec + length_sec, fp);
        let (u, v) = clip_frame_cover(start_sec, length_sec, fp);
        assert!(u <= a && u <= c, "cover start {u} misses {a}/{c}");
        assert!(v >= b && v >= d, "cover end {v} misses {b}/{d}");
    }
}

/// 【耦合】`mixdown` 把导出偏移写回 `pitch_edit` 时用的起点（[`frame_at_time`]）必须
/// 等于导出侧读窗口的起点（[`clip_frame_window`] 的 `.0`）。两者各写一份取整就会
/// 把"这一帧的原值 + 下一帧的偏移量"拼在一起 —— 这条断言把"同一处"钉住。
#[test]
fn the_apply_origin_equals_the_export_window_start() {
    for fp in [5.0_f64, 10.0, 2.5] {
        for step in 0..120 {
            let start_sec = step as f64 * 0.0173;
            let length_sec = 0.41 + step as f64 * 0.0037;
            assert_eq!(
                frame_at_time(start_sec, fp),
                clip_frame_window(start_sec, length_sec, fp).0,
                "fp={fp} start={start_sec}"
            );
        }
    }
}

/// 负数 / NaN / 0 帧周期都不能产出巨大的帧号或 panic。
#[test]
fn hostile_inputs_clamp_to_the_first_frame() {
    assert_eq!(frame_at_time(-5.0, 5.0), 0);
    assert_eq!(frame_at_time(f64::NAN, 5.0), 0);
    assert_eq!(frame_at_time(f64::INFINITY, 5.0), 0);
    assert_eq!(frame_count_for_length(-1.0, 5.0), 0);
    // 帧周期的兜底沿用全仓库的 `.max(0.1)`（NaN 被 max 吃掉 ⇒ 0.1 ms），
    // 所以 1 s 会算出 10000 帧 —— 荒谬但不 panic，且与其它调用点口径一致。
    assert_eq!(frame_count_for_length(1.0, f64::NAN), 10_000);
    assert_eq!(frame_at_time(1.0, 0.0), 10_000, "0 帧周期按 0.1ms");
    assert_eq!(frame_span_covering(-1.0, -0.5, 5.0), (0, 0));
}
