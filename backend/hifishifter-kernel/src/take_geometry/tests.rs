use super::*;

fn base() -> TakeGeometry {
    TakeGeometry {
        start_offset_sec: 0.0,
        item_length_sec: 1.0,
        play_rate_signed: 1.0,
        media_duration_sec: Some(2.0),
        section: None,
        reversed: Some(false),
        loop_enabled: false,
    }
}

fn win(start: f64, end: f64) -> ForwardWindow {
    ForwardWindow::new(start, end).unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// 【为什么钉这条】这是探针实测夹具：媒体 2.0 s、正向窗口 [0.25, 1.25]、
/// 倒放 take 的 D_STARTOFFS = 0.75。复原点错一位，用户就会看到"方向与 REAPER
/// 完全相反"。
#[test]
fn reversed_take_un_mirrors_to_the_forward_window() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        reversed: Some(true),
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.25, 1.25)));
}

/// 同一个夹具，但 SECTION 覆盖整个媒体（REAPER 实测给的就是这个形状）：
/// 段末端与媒体末端重合，结果必须与上一条相同。
#[test]
fn a_full_media_reverse_section_matches_the_sectionless_case() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        section: Some(SourceSection {
            start_sec: 0.0,
            length_sec: Some(2.0),
        }),
        reversed: Some(true),
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.25, 1.25)));
}

/// **倒放 take 的正向窗口落在素材前半段时，SOFFS 仍然是镜像量。**
///
/// 【为什么这条是"分割后右段偏移错误"的回归】媒体 2.0、正向窗口 [0.1, 0.9) ⇒
/// 镜像后的 D_STARTOFFS = 1.1 > D/2。旧实现里的"绝对坐标"第二解释会在这里
/// 胜出（它比较的是"哪种解释能消费更长一段"），把 anchor 换成 1.1，窗口变成
/// [0.3, 1.1) —— 整体偏移 0.2 s。宿主分割右半段恰好把 soffs 推过 D/2，
/// 于是"一分就错"。倒放分支只能有一个解释：max - soffs。
#[test]
fn a_reversed_take_in_the_first_half_keeps_its_mirrored_window() {
    let geometry = TakeGeometry {
        start_offset_sec: 1.1,
        item_length_sec: 0.8,
        section: Some(SourceSection {
            start_sec: 0.0,
            length_sec: Some(2.0),
        }),
        reversed: Some(true),
        ..base()
    };
    let window = geometry.forward_source_window().expect("window known");
    assert!(close(window.start(), 0.1), "got {window:?}");
    assert!(close(window.end(), 0.9), "got {window:?}");
}

/// 同一个夹具把 soffs 扫过中点：倒放分支的窗口必须**连续**，不能在中点换解释。
#[test]
fn a_reversed_window_never_switches_interpretation_at_the_midpoint() {
    for soffs in [0.1, 0.4, 0.9, 1.1, 1.6] {
        let geometry = TakeGeometry {
            start_offset_sec: soffs,
            item_length_sec: 0.5,
            section: Some(SourceSection {
                start_sec: 0.0,
                length_sec: Some(2.0),
            }),
            reversed: Some(true),
            ..base()
        };
        let window = geometry.forward_source_window().expect("window known");
        assert!(close(window.end(), 2.0 - soffs), "soffs={soffs}");
        assert!(
            close(window.start(), (2.0 - soffs - 0.5).max(0.0)),
            "soffs={soffs}"
        );
    }
}

/// 正放 + SECTION 的既有行为逐位不变：SECTION 起点 > 0 时仍按绝对坐标读。
#[test]
fn a_forward_take_with_a_section_still_reads_the_absolute_offset() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.5,
        item_length_sec: 0.5,
        section: Some(SourceSection {
            start_sec: 0.25,
            length_sec: Some(1.0),
        }),
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.5, 1.0)));
}

/// 正放 take 的窗口就是"锚点 → 锚点 + 消耗量"，且**不**按媒体时长钳制
/// （超出部分是静音尾巴，REAPER 的 Slip/拖边语义依赖它）。
#[test]
fn forward_window_is_derived_and_not_clamped_to_the_media() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.25,
        item_length_sec: 3.0,
        media_duration_sec: Some(2.0),
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.25, 3.25)));
}

/// 负 SOFFS（REAPER 左延伸 item 的前导静音）只在"正放 + 无 SECTION"时保留符号。
/// 这条一旦被"统一钳到 [0, D]"改掉，前导静音就会整段错位。
#[test]
fn negative_soffs_survives_for_a_forward_take_without_a_section() {
    let geometry = TakeGeometry {
        start_offset_sec: -0.5,
        item_length_sec: 1.0,
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(-0.5, 0.5)));
}

/// 负速率是倒放的**另一个**来源；`MODE` 按**位**判，不是按 `> 0`。
///
/// 【为什么钉死 `MODE 1` 是正放】真机读数表（模块文档）：`MODE 1` 下
/// `PCM_Source_GetSectionInfo` 报 `reverse=false`，它是"整份媒体"的正放段。
/// 按 `> 0` 判方向会把每个 `MODE 1` 的工程读成倒放。
#[test]
fn negative_play_rate_is_reversed_like_a_section_mode() {
    assert!(TakeGeometry::reversed_from_host(-1.0, 0));
    assert!(
        TakeGeometry::reversed_from_host(1.0, 3),
        "MODE 3 = 整媒体 + 反向"
    );
    assert!(
        TakeGeometry::reversed_from_host(1.0, 2),
        "MODE 2 = 段 + 反向"
    );
    assert!(
        !TakeGeometry::reversed_from_host(1.0, 1),
        "MODE 1 是正放的整媒体段"
    );
    assert!(!TakeGeometry::reversed_from_host(1.0, 0));
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        play_rate_signed: -1.0,
        reversed: Some(TakeGeometry::reversed_from_host(-1.0, 0)),
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.25, 1.25)));
}

/// `MODE` 置了整媒体位时，RPP 里的 `STARTPOS/LENGTH` 不是段边界。
#[test]
fn a_whole_source_mode_ignores_the_section_bounds() {
    assert_eq!(
        section_from_rpp(3, 0.0, Some(3.0)),
        None,
        "MODE 3 报的是整份媒体，边界无效"
    );
    assert_eq!(
        section_from_rpp(1, 5.0, Some(3.0)),
        None,
        "MODE 1 同样忽略边界（正放）"
    );
    assert_eq!(
        section_from_rpp(0, 5.0, Some(3.0)),
        Some(SourceSection {
            start_sec: 5.0,
            length_sec: Some(3.0)
        }),
        "MODE 0 是真正的段"
    );
    assert_eq!(
        section_from_rpp(2, 5.0, Some(3.0)),
        Some(SourceSection {
            start_sec: 5.0,
            length_sec: Some(3.0)
        }),
        "MODE 2 是反向段，边界照旧有效"
    );
}

/// 倒放 Loop 走"锚点 → 区间起点"的完整区间，不被 item 长度钳制。
#[test]
fn reversed_loop_takes_the_whole_interval_from_the_anchor() {
    let geometry = TakeGeometry {
        start_offset_sec: 1.0,
        item_length_sec: 0.5,
        media_duration_sec: Some(4.0),
        reversed: Some(true),
        loop_enabled: true,
        ..base()
    };
    // 锚点 = 4.0 − 1.0 = 3.0；回绕区间 = [0, 3.0]。
    assert_eq!(geometry.forward_source_window(), Some(win(0.0, 3.0)));
}

/// 正放 Loop：区间到媒体末端。
#[test]
fn forward_loop_extends_to_the_media_end() {
    let geometry = TakeGeometry {
        start_offset_sec: 1.0,
        item_length_sec: 0.5,
        media_duration_sec: Some(4.0),
        loop_enabled: true,
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(1.0, 4.0)));
}

/// **轴未知时不给窗口** —— 旧实现"退回原始读数"，把镜像量当成正向起点用。
///
/// 【为什么这是本模块唯一正确的处置】`soffs` 在倒放 take 上是镜像量
/// （`axis − 正向终点`）。轴不知道时，`soffs` 与"正向起点"之间**没有**任何可用的
/// 等式 —— 拿它当起点，整段内容就偏移 `2·soffs − D`（F-4 夹具：D=2、soffs=0.75
/// ⇒ 得 `[0, 0.75]`，正确是 `[0.25, 1.25]`）。宁可交 `None` 让调用方保留宿主
/// 镜像坐标并留读数，也不交一个看起来合法的错窗口。
#[test]
fn an_unknown_axis_yields_no_window_instead_of_a_raw_offset() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        media_duration_sec: None,
        reversed: Some(true),
        ..base()
    };
    assert_eq!(
        geometry.forward_source_window(),
        None,
        "轴未知时不得把镜像量当成正向起点"
    );
    // 正放不受影响：它的窗口不需要轴。
    let forward = TakeGeometry {
        start_offset_sec: 0.75,
        media_duration_sec: None,
        reversed: Some(false),
        ..base()
    };
    assert_eq!(forward.forward_source_window(), Some(win(0.75, 1.75)));
}

/// **方向位读不到时不给窗口** —— "不知道是不是倒放"与"确实是正放"必须分开。
#[test]
fn an_unknown_direction_yields_no_window() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        reversed: None,
        ..base()
    };
    assert!(!geometry.direction_known());
    assert_eq!(geometry.forward_source_window(), None);
}

/// 写回是读取的逆运算：host_start_offset(正向终点) 必须还原出宿主读数。
#[test]
fn host_start_offset_inverts_the_forward_window() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.75,
        reversed: Some(true),
        ..base()
    };
    let window = geometry.forward_source_window().expect("window known");
    let mirrored = host_start_offset(window, Some(2.0)).expect("axis known");
    assert!(close(mirrored.value(), 0.75), "got {mirrored:?}");
}

/// 轴不可用时宁可拒绝写回，也不写出一个错的起点。
#[test]
fn host_start_offset_refuses_without_an_axis() {
    let window = win(0.25, 1.25);
    assert_eq!(host_start_offset(window, None), None);
    assert_eq!(host_start_offset(window, Some(0.0)), None);
    // 窗口本身不可能非有限（[ForwardWindow::new] 已经拒绝），这里只钉"轴"这一侧。
}

/// 无 SECTION、有媒体时长：SOFFS 即锚点，窗口是派生区间。
#[test]
fn a_plain_trim_maps_directly() {
    let geometry = TakeGeometry {
        start_offset_sec: 0.25,
        item_length_sec: 1.0,
        ..base()
    };
    assert_eq!(geometry.forward_source_window(), Some(win(0.25, 1.25)));
}

/// 【为什么钉住"退化"而不是"修好"】某些输入会给出零长窗口：镜像锚点被钳到下界
/// 时该 take 没有可反向消费的源内容，正放 Loop 的锚点被钳到段末端时回绕区间为空。
#[test]
fn degenerate_windows_are_pinned_as_known_boundaries() {
    let beyond_media = TakeGeometry {
        start_offset_sec: 2.0,
        media_duration_sec: Some(2.0),
        reversed: Some(true),
        ..base()
    };
    assert_eq!(beyond_media.forward_source_window(), Some(win(0.0, 0.0)));

    let clamped_loop = TakeGeometry {
        start_offset_sec: 1.5,
        item_length_sec: 1.0,
        media_duration_sec: Some(2.0),
        section: Some(SourceSection {
            start_sec: 0.25,
            length_sec: Some(1.0),
        }),
        loop_enabled: true,
        ..base()
    };
    assert_eq!(clamped_loop.forward_source_window(), Some(win(1.25, 1.25)));
}

/// 内容存在的区间里（SOFFS 落在段内、且窗口能装下消耗量）窗口严格非零 ——
/// 这是那段兜底**本来想保护**的范围，也是实际工程里唯一会出现的范围。
#[test]
fn a_content_bearing_window_is_never_degenerate() {
    for start_offset in [0.0, 0.25, 0.5, 0.75, 1.0] {
        for reversed in [false, true] {
            let geometry = TakeGeometry {
                start_offset_sec: start_offset,
                item_length_sec: 1.0,
                media_duration_sec: Some(2.0),
                reversed: Some(reversed),
                ..base()
            };
            let window = geometry.forward_source_window().expect("window known");
            assert!(
                window.end() > window.start(),
                "degenerate window for offset={start_offset} reversed={reversed}: {window:?}"
            );
        }
    }
}

/// 分割切分：正放从起点向右切，倒放从终点向左切；两半必须划分父段。
#[test]
fn a_split_child_partitions_the_parent_window_from_both_sides() {
    let parent = win(0.25, 1.25);
    // 正放：左 [0.25, 0.75)，右 [0.75, 1.25)。
    assert_eq!(
        split_child_window(parent, 1.0, 0.0, 0.5, false),
        Some(win(0.25, 0.75))
    );
    assert_eq!(
        split_child_window(parent, 1.0, 0.5, 0.5, false),
        Some(win(0.75, 1.25))
    );
    // 倒放：左 [0.75, 1.25)，右 [0.25, 0.75) —— 从终点向左切。
    assert_eq!(
        split_child_window(parent, 1.0, 0.0, 0.5, true),
        Some(win(0.75, 1.25))
    );
    assert_eq!(
        split_child_window(parent, 1.0, 0.5, 0.5, true),
        Some(win(0.25, 0.75))
    );
}

/// 拉伸过的父段：切分按 |rate| 折算，位置与宽度同时缩放。
#[test]
fn a_split_child_scales_with_the_play_rate() {
    let parent = win(0.0, 2.0);
    assert_eq!(
        split_child_window(parent, 2.0, 0.25, 0.25, false),
        Some(win(0.5, 1.0))
    );
    assert_eq!(
        split_child_window(parent, 2.0, 0.25, 0.25, true),
        Some(win(1.0, 1.5))
    );
}

/// 类型层拒绝：起点晚于终点、或任一端非有限，都不是窗口。
#[test]
fn a_forward_window_rejects_inverted_or_nonfinite_input() {
    assert!(ForwardWindow::new(1.0, 0.0).is_none());
    assert!(ForwardWindow::new(f64::NAN, 1.0).is_none());
    assert!(ForwardWindow::new(0.0, f64::INFINITY).is_none());
    assert!(ForwardWindow::new(0.5, 0.5).is_some());
}
