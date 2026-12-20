use super::*;
use crate::take_geometry::SourceSection;

fn geometry(
    soffs: f64,
    item_length: f64,
    media: Option<f64>,
    section: Option<SourceSection>,
    reversed: bool,
    looped: bool,
) -> TakeGeometry {
    TakeGeometry {
        start_offset_sec: soffs,
        item_length_sec: item_length,
        play_rate_signed: 1.0,
        media_duration_sec: media,
        section,
        reversed: Some(reversed),
        loop_enabled: looped,
    }
}

fn take(id: &str, geometry: TakeGeometry) -> TakeRow {
    TakeRow {
        id: id.to_string(),
        name: id.to_string(),
        active: true,
        geometry,
        channel_mode: 0,
        midi_take: None,
    }
}

fn item(guid: &str, start: f64, length: f64, takes: Vec<TakeRow>) -> ItemRow {
    ItemRow {
        guid: guid.to_string(),
        track_id: format!("host-track-{guid}"),
        name: guid.to_string(),
        start_sec: start,
        length_sec: length,
        takes,
        active_take: 0,
        loop_source: false,
        muted: false,
        gain: 1.0,
    }
}

fn row(key: u64, start: f64, duration: f64) -> RegionRow {
    RegionRow {
        key,
        clip_id: format!("ara-region-{key}"),
        track_id: "track-a".to_string(),
        start_sec: start,
        duration_sec: duration,
        source_start_sec: 0.0,
        source_end_sec: 3.0,
        playback_rate: 1.0,
        name: format!("r{key}"),
        source_id: format!("source-{key}"),
        modification_id: format!("modification-{key}"),
        source_sample_rate: 44_100.0,
        source_duration_sec: 3.0,
        source_channels: 2,
        degenerate: false,
    }
}

fn track(id: &str) -> TrackRow {
    TrackRow {
        id: id.to_string(),
        name: id.to_string(),
        order: 0,
        color: String::new(),
    }
}

/// **不变量：每条 clip 都有一条轨道可落脚。**
///
/// 【为什么这是回归】MIDI item 没有 ARA region，它的 clip 只能带宿主清单给的轨道
/// id（`host-track-{guid}`），而装配的轨道行来自 region 侧（`ara-sequence-*`）。
/// 少了补位，装配产物里就有一条"指向不存在轨道"的 clip —— 下游
/// `workspace_timeline_locked` 的父链求解会以 `workspace track identity missing`
/// 整体失败，用户看到的是报错 + 全部 Clip 停在占位。
#[test]
fn every_clip_lands_on_an_existing_track() {
    let mut item = item(
        "midi-guid",
        0.0,
        2.0,
        vec![take(
            "t1",
            geometry(0.0, 2.0, Some(2.0), None, false, false),
        )],
    );
    item.track_id = "host-track-{midi-guid}".into();
    // region 表为空：这条 item 没有任何 ARA region（正是 MIDI item 的形状）。
    let assembly = assemble(&[item], &[]);
    assert_eq!(assembly.clips.len(), 1);
    let timeline = assembly.timeline(&[], 120.0);
    assert_eq!(timeline.clips.len(), 1);
    let clip = &timeline.clips[0];
    assert!(
        timeline
            .tracks
            .iter()
            .any(|track| track.id == clip.track_id),
        "clip 的轨道必须真实存在：clip.track_id={}",
        clip.track_id
    );
}

/// K1：没有宿主清单（ARA-only 后端）时，每条 region 一条 clip，id 与旧映射逐字相同。
///
/// 【为什么这是本轮最要紧的一条回归】Cubase / Studio One 不暴露 item 枚举，
/// 它们走的就是这条回退路径。回退路径一变，所有既有映射测试都会失去意义。
#[test]
fn k1_no_items_yields_one_clip_per_region_with_the_legacy_ids() {
    let rows = vec![row(11, 0.0, 1.0), row(22, 1.0, 2.0), row(33, 3.0, 0.5)];
    let assembly = assemble(&[], &rows);
    assert_eq!(assembly.clips.len(), 3);
    assert_eq!(
        assembly
            .clips
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["ara-region-11", "ara-region-22", "ara-region-33"]
    );
    // 回退路径同样记 `spans`（1 条 region → 1 条 clip）：`clip_ids` 就是由它
    // 反算的，缺了它 ARA-only 宿主上一条 clip 都发布不出去。
    assert_eq!(assembly.spans.len(), 3);
    assert_eq!(assembly.spans["ara-region-22"], vec![1]);
    assert!(assembly.unbound.is_empty());
    // 源窗口与倍率来自 region 行本身。
    assert_eq!(assembly.clips[1].start_sec, 1.0);
    assert_eq!(assembly.clips[1].length_sec, 2.0);
    assert_eq!(assembly.clips[1].source_path.as_deref(), Some("source-22"));
    assert_eq!(assembly.clips[1].source_start_sec, 0.0);
    assert_eq!(assembly.clips[1].source_end_sec, 3.0);
}

/// **I9：一条越界的 region 只降级一段音频，不让 item 失去媒体身份。**
///
/// 【为什么这是回归】越界 region 此前被整条跳过 ⇒ 该 item 拿不到 `media` ⇒
/// `clip_for_item` 写出 `source_path = null` ⇒ 界面上一条永远"正在等待宿主完成
/// 音频分配"的占位，而且它永远进不了 `clip_ids`（`spans` 只为有 region 的 item 建
/// 条目）⇒ 显示/分析两份投影永久不同 ⇒ 自激渲染。
///
/// 现在：退化行照常给出媒体身份，源窗口收成空（= 静音），`spans` 照常建条目。
#[test]
fn a_degenerate_region_keeps_the_item_and_plays_silence() {
    let item = item(
        "degenerate-guid",
        0.0,
        1.0,
        vec![take(
            "t1",
            geometry(0.0, 1.0, Some(1.0), None, false, false),
        )],
    );
    let mut degenerate = row(9, 0.0, 1.0);
    degenerate.degenerate = true;
    degenerate.source_start_sec = 3.0;
    degenerate.source_end_sec = 3.0;
    let assembly = assemble(&[item], &[degenerate]);
    assert_eq!(assembly.clips.len(), 1, "item 必须仍然产出一条 clip");
    let clip = &assembly.clips[0];
    assert_eq!(
        clip.source_path.as_deref(),
        Some("source-9"),
        "媒体身份必须保留（否则界面是一条永远等待的占位）"
    );
    assert_eq!(clip.source_start_sec, 3.0);
    assert_eq!(clip.source_end_sec, 3.0, "空源窗口 ⇒ 渲染输出静音");
    assert_eq!(clip.length_sec, 1.0, "几何仍然是宿主的事实");
    assert_eq!(assembly.spans.get(&clip.id).map(Vec::len), Some(1));
}

/// 没有宿主清单时，退化 region 同样产出一条（静音的）clip，而不是消失。
#[test]
fn an_unmappable_region_no_longer_hides_the_item() {
    let mut degenerate = row(4, 0.0, 0.5);
    degenerate.degenerate = true;
    degenerate.source_start_sec = 0.0;
    degenerate.source_end_sec = 0.0;
    let assembly = assemble(&[], &[degenerate]);
    assert_eq!(assembly.clips.len(), 1);
    assert_eq!(assembly.clips[0].source_start_sec, 0.0);
    assert_eq!(assembly.clips[0].source_end_sec, 0.0);
    assert_eq!(assembly.spans.len(), 1, "clip_ids 必须仍然能反算出它");
}

/// K2：**clip 条数 == item 条数**。
#[test]
fn k2_clip_count_equals_item_count() {
    let items: Vec<ItemRow> = (0..12)
        .map(|index| {
            item(
                &format!("guid-{index}"),
                index as f64,
                1.0,
                vec![take("t", geometry(0.0, 1.0, Some(3.0), None, false, false))],
            )
        })
        .collect();
    let rows: Vec<RegionRow> = (0..12)
        .map(|index| row(index as u64 + 1, index as f64, 1.0))
        .collect();
    let assembly = assemble(&items, &rows);
    assert_eq!(assembly.clips.len(), 12);
    assert!(assembly.unbound.is_empty());
    for (index, clip) in assembly.clips.iter().enumerate() {
        assert_eq!(clip.id, format!("ara-item-guid-{index}"));
    }
}

/// K3：**用户报障 1**。一个 3 s 素材被循环延伸到 12 s，宿主给出 4 条每节一条的
/// region —— 装配结果必须是**一条** 12 s 的 clip，而不是 1 + 4 条。
#[test]
fn k3_a_loop_extended_item_presents_exactly_one_clip() {
    let mut host = item(
        "loop",
        0.0,
        12.0,
        vec![take("t", geometry(0.0, 12.0, Some(3.0), None, false, true))],
    );
    host.loop_source = true;
    let rows: Vec<RegionRow> = (0..4)
        .map(|index| row(index + 1, index as f64 * 3.0, 3.0))
        .collect();
    let assembly = assemble(&[host], &rows);
    assert_eq!(assembly.clips.len(), 1, "一个 item 只允许一条 clip");
    let clip = &assembly.clips[0];
    assert_eq!(clip.id, "ara-item-loop");
    assert_eq!(clip.length_sec, 12.0, "长度必须是整段，不是一节");
    assert!(clip.loop_enabled);
    assert_eq!(clip.loop_period_sec, Some(3.0), "周期是媒体总长");
    assert_eq!(assembly.spans["ara-item-loop"], vec![0, 1, 2, 3]);
    assert!(assembly.unbound.is_empty(), "4 条 region 全部有归属");
}

/// K4：包含判据。落在 item 之内 ⇒ 挂上；跨出 item 边界 ⇒ 不挂。
#[test]
fn k4_containment_decides_and_crossing_the_boundary_does_not_attach() {
    let host = item(
        "a",
        2.0,
        4.0,
        vec![take(
            "t",
            geometry(0.0, 4.0, Some(10.0), None, false, false),
        )],
    );
    let inside = row(1, 3.0, 2.0);
    let outside = row(2, 5.0, 4.0);
    assert!(region_belongs_to(&inside, &host));
    assert!(!region_belongs_to(&outside, &host));
    let assembly = assemble(&[host], &[inside, outside]);
    assert_eq!(assembly.clips.len(), 1);
    assert_eq!(assembly.unbound, vec![1]);
}

/// K5：两条 item 都包含同一条 region ⇒ 取**跨度最小**的那一条。
#[test]
fn k5_the_tightest_containing_item_wins() {
    let wide = item(
        "wide",
        0.0,
        10.0,
        vec![take(
            "t",
            geometry(0.0, 10.0, Some(20.0), None, false, false),
        )],
    );
    let tight = item(
        "tight",
        2.0,
        3.0,
        vec![take(
            "t",
            geometry(0.0, 3.0, Some(20.0), None, false, false),
        )],
    );
    let assembly = assemble(&[wide, tight], &[row(7, 2.5, 2.0)]);
    assert_eq!(assembly.clips.len(), 2);
    assert_eq!(assembly.spans["ara-item-tight"], vec![0]);
    assert!(!assembly.spans.contains_key("ara-item-wide"));
}

/// K6：跨度与起点都相同的两条 item ⇒ 判**歧义**、不挂、不画。
///
/// 【为什么宁可丢】猜错的代价是写回到**别的** item 上（移动、切分、fade、音量
/// 互相覆盖且没有一侧报错）。宁可如实报"认不出"，也不猜。
#[test]
fn k6_identical_candidates_are_ambiguous_and_stay_unbound() {
    let a = item(
        "a",
        0.0,
        4.0,
        vec![take("t", geometry(0.0, 4.0, Some(9.0), None, false, false))],
    );
    let b = item(
        "b",
        0.0,
        4.0,
        vec![take("t", geometry(0.0, 4.0, Some(9.0), None, false, false))],
    );
    let assembly = assemble(&[a, b], &[row(1, 0.0, 4.0)]);
    assert_eq!(assembly.clips.len(), 2);
    assert_eq!(assembly.unbound, vec![0]);
    assert!(assembly.spans.is_empty());
}

/// K7：一条完全落在所有 item 之外的 region ⇒ 进 unbound，**不产生 clip**。
#[test]
fn k7_a_region_outside_every_item_produces_no_clip() {
    let host = item(
        "a",
        0.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let assembly = assemble(&[host], &[row(1, 100.0, 1.0)]);
    assert_eq!(assembly.clips.len(), 1);
    assert_eq!(assembly.unbound, vec![0]);
    assert!(assembly.spans.is_empty());
}

/// K8：正放 / 倒放 / 循环三种 take 的源窗口与 [TakeGeometry] 逐字段相同。
#[test]
fn k8_the_source_window_comes_from_the_shared_geometry_solver() {
    for (reversed, looped, soffs) in [
        (false, false, 0.5),
        (true, false, 0.75),
        (false, true, 0.5),
        (true, true, 0.75),
    ] {
        let host = item(
            "a",
            0.0,
            1.0,
            vec![take(
                "t",
                geometry(soffs, 1.0, Some(2.0), None, reversed, looped),
            )],
        );
        let expected = host.takes[0].geometry.forward_source_window().unwrap();
        let assembly = assemble(&[host], &[]);
        let clip = &assembly.clips[0];
        assert!(
            (clip.source_start_sec - expected.start()).abs() < 1e-9,
            "reversed={reversed} looped={looped}: start {} vs {}",
            clip.source_start_sec,
            expected.start()
        );
        assert!(
            (clip.source_end_sec - expected.end()).abs() < 1e-9,
            "reversed={reversed} looped={looped}: end {} vs {}",
            clip.source_end_sec,
            expected.end()
        );
    }
}

/// K9：有 SECTION 时周期 = 段长；没有时 = 源总长。
#[test]
fn k9_the_loop_period_prefers_the_section_length() {
    let section = SourceSection {
        start_sec: 1.0,
        length_sec: Some(2.5),
    };
    let mut with_section = item(
        "s",
        0.0,
        7.0,
        vec![take(
            "t",
            geometry(0.0, 7.0, Some(9.0), Some(section), false, true),
        )],
    );
    with_section.loop_source = true;
    let mut without = item(
        "p",
        0.0,
        7.0,
        vec![take("t", geometry(0.0, 7.0, Some(9.0), None, false, true))],
    );
    without.loop_source = true;
    let assembly = assemble(&[with_section, without], &[]);
    assert_eq!(assembly.clips[0].loop_period_sec, Some(2.5));
    assert_eq!(assembly.clips[1].loop_period_sec, Some(9.0));
}

/// K11：没有任何 region 的 item 仍然产生一条 clip（无音频），不被丢掉。
#[test]
fn k11_an_item_without_any_region_still_presents_one_clip() {
    let host = item(
        "silent",
        4.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let assembly = assemble(&[host], &[]);
    assert_eq!(assembly.clips.len(), 1);
    assert_eq!(assembly.clips[0].start_sec, 4.0);
    assert!(
        assembly.clips[0].source_path.is_none(),
        "没有 region ⇒ 没有 ARA 源身份（音频仍在授权路径之外）"
    );
}

/// K12：工程长度 = max(item.start + item.length)，与 region 无关。
#[test]
fn k12_project_length_follows_the_items() {
    // 两条 item 落在**同一条**轨道上（本用例只关心工程长度；轨道补位由
    // `every_clip_lands_on_an_existing_track` 单独覆盖）。
    let mut a = item(
        "a",
        0.0,
        4.0,
        vec![take("t", geometry(0.0, 4.0, Some(9.0), None, false, false))],
    );
    a.track_id = "track-a".into();
    let mut b = item(
        "b",
        10.0,
        5.0,
        vec![take("t", geometry(0.0, 5.0, Some(9.0), None, false, false))],
    );
    b.track_id = "track-a".into();
    let assembly = assemble(&[a, b], &[row(1, 0.0, 1.0)]);
    let timeline = assembly.timeline(&[track("track-a")], 120.0);
    assert_eq!(timeline.project_sec, 15.0);
    assert_eq!(timeline.bpm, 120.0);
    assert_eq!(timeline.tracks.len(), 1);
    assert_eq!(timeline.clips.len(), 2);
}

/// K13：spans 按 region 起点升序，且覆盖全部挂上的 row。
#[test]
fn k13_spans_are_sorted_by_region_start() {
    let host = item(
        "a",
        0.0,
        9.0,
        vec![take("t", geometry(0.0, 9.0, Some(3.0), None, false, true))],
    );
    // 故意乱序传入。
    let rows = vec![row(3, 6.0, 3.0), row(1, 0.0, 3.0), row(2, 3.0, 3.0)];
    let assembly = assemble(&[host], &rows);
    assert_eq!(assembly.spans["ara-item-a"], vec![1, 2, 0]);
}

/// K14：同一输入装配两次 ⇒ clip id 与顺序完全一致（id 不可变）。
#[test]
fn k14_assembling_twice_is_bit_identical() {
    let items = vec![
        item(
            "a",
            0.0,
            4.0,
            vec![take(
                "t1",
                geometry(0.0, 4.0, Some(9.0), None, false, false),
            )],
        ),
        item(
            "b",
            4.0,
            4.0,
            vec![take("t2", geometry(1.0, 4.0, Some(9.0), None, false, true))],
        ),
    ];
    let rows = vec![row(1, 0.0, 4.0), row(2, 4.0, 4.0)];
    let first = assemble(&items, &rows);
    let second = assemble(&items, &rows);
    let ids = |a: &Assembly| a.clips.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&first), ids(&second));
    assert_eq!(first.spans, second.spans);
    assert_eq!(first.clips[0].start_sec, second.clips[0].start_sec);
}

/// **K17：装配结果与输入顺序无关。**
///
/// 【为什么这条不是 K14 的重复】K14 钉的是"同一份输入装配两次结果相同"（幂等）；
/// 这一条钉的是"**输入换一个顺序**结果仍然相同"。宿主交付 items / regions 的顺序
/// 没有任何保证（一次粘贴的 52 个 region 到达顺序与工程顺序无关），而装配里到处是
/// "先到先得"式的选择（最紧的容器、同分则歧义、span 排序）。任何一处把"遍历顺序"
/// 当成"优先级"，就会表现成"粘贴之后某几条 clip 的源换了"—— 一个既不报错、也不
/// 可复现的缺陷。
#[test]
fn k17_the_result_does_not_depend_on_input_order() {
    let items = vec![
        item(
            "a",
            0.0,
            4.0,
            vec![take(
                "t1",
                geometry(0.0, 4.0, Some(9.0), None, false, false),
            )],
        ),
        item(
            "b",
            4.0,
            4.0,
            vec![take("t2", geometry(1.0, 4.0, Some(9.0), None, false, true))],
        ),
        item(
            "c",
            8.0,
            4.0,
            vec![take(
                "t3",
                geometry(0.0, 4.0, Some(9.0), None, false, false),
            )],
        ),
    ];
    let rows = vec![row(1, 0.0, 4.0), row(2, 4.0, 4.0), row(3, 8.0, 4.0)];
    // 逐项比较的读数：id、起点、长度、源窗口、循环周期。
    let readout = |assembly: &Assembly| {
        let mut rows = assembly
            .clips
            .iter()
            .map(|clip| {
                format!(
                    "{}|{:.6}|{:.6}|{:.6}|{:?}",
                    clip.id,
                    clip.start_sec,
                    clip.length_sec,
                    clip.source_start_sec,
                    clip.loop_period_sec,
                )
            })
            .collect::<Vec<_>>();
        rows.sort();
        rows
    };
    let expected = readout(&assemble(&items, &rows));
    assert_eq!(expected.len(), 3, "夹具必须先真的装配出三条 clip");

    // 反转：宿主把同一批内容按相反顺序交付。
    let reversed_items: Vec<_> = items.iter().rev().cloned().collect();
    let reversed_rows: Vec<_> = rows.iter().rev().cloned().collect();
    assert_eq!(
        readout(&assemble(&reversed_items, &reversed_rows)),
        expected,
        "输入顺序不得改变装配结果"
    );

    // 交叉：items 与 regions 的相对顺序**互相**错开（真实回调就是这样交错的）。
    let rotated_items = vec![items[1].clone(), items[2].clone(), items[0].clone()];
    let rotated_rows = vec![rows[2].clone(), rows[0].clone(), rows[1].clone()];
    assert_eq!(
        readout(&assemble(&rotated_items, &rotated_rows)),
        expected,
        "items 与 regions 的相对顺序错开时结果也必须相同"
    );
}

/// K15：源总长未知 ⇒ loop_period 为 None，且装配结果**明确标出**它。
///
/// 【为什么这条必须可观测】周期未知时内核会退化成"按 clip 自身长度回绕" ——
/// 也就是**完全不循环**，后半段静音。而"后半段没声音"在插件里无法与
/// "宿主没给音频"区分，用户只会以为自己的素材坏了。
#[test]
fn k15_an_unknown_loop_period_is_reported_not_guessed() {
    let mut host = item(
        "a",
        0.0,
        9.0,
        vec![take("t", geometry(0.0, 9.0, None, None, false, true))],
    );
    host.loop_source = true;
    let assembly = assemble(&[host], &[]);
    assert_eq!(assembly.clips[0].loop_period_sec, None);
    assert_eq!(assembly.unknown_loop_period, vec!["ara-item-a".to_string()]);
}

/// K16：unbound 的下标与实际相符。
#[test]
fn k16_unbound_indices_point_at_the_rows_that_matched_nothing() {
    let host = item(
        "a",
        0.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let rows = vec![row(1, 0.0, 1.0), row(2, 50.0, 1.0), row(3, 1.0, 1.0)];
    let assembly = assemble(&[host], &rows);
    assert_eq!(assembly.unbound, vec![1]);
    assert_eq!(assembly.spans["ara-item-a"], vec![0, 2]);
}

/// 一个 take 都不报告的 item 也必须能装配（不能因为取 active 而下标越界 panic）。
#[test]
fn an_item_without_takes_still_assembles() {
    let mut host = item("a", 0.0, 1.0, vec![]);
    host.name = String::new();
    let assembly = assemble(&[host], &[]);
    assert_eq!(assembly.clips.len(), 1);
    assert_eq!(assembly.clips[0].id, "ara-item-a");
    // `normalize_takes()` 会为"没有 take 的扁平 clip"补一条，因此这里断言
    // 的是"**没有**宿主 take 身份"而不是"take 列表为空"。
    assert!(assembly.clips[0].source_path.is_none());
    assert_eq!(assembly.clips[0].name, "ara-item-a");
}

/// 这一轮的 item 挂不上 region（两份输入不同代）⇒ 上一轮有源的 clip 必须**保住**
/// 源，而几何仍然取 item。这是"拖一下 item，波形与音高线全没了"的那条回归。
#[test]
fn a_bound_clip_never_loses_its_source_to_a_race() {
    // 上一轮：region 与 item 对齐，clip 有源。
    let host = item(
        "a",
        1.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let previous = assemble(std::slice::from_ref(&host), &[row(7, 1.0, 2.0)]).clips;
    assert_eq!(previous[0].source_path.as_deref(), Some("source-7"));
    // 这一轮：item 已经挪到 5.0，region 还停在 1.0 ⇒ 挂不上 ⇒ 装配出的是无源 clip。
    let mut moved = host.clone();
    moved.start_sec = 5.0;
    let mut clips = assemble(std::slice::from_ref(&moved), &[row(7, 1.0, 2.0)]).clips;
    assert!(clips[0].source_path.is_none(), "先确认这一轮真的丢了源");
    let live: BTreeSet<String> = ["source-7".to_string()].into_iter().collect();
    assert_eq!(inherit_media(&mut clips, &previous, &live), 1);
    assert_eq!(clips[0].source_path.as_deref(), Some("source-7"));
    // 几何仍取 item，不是 region 的。
    assert_eq!(clips[0].start_sec, 5.0);
    assert_eq!(clips[0].length_sec, 2.0);
    // 扁平投影与 take 存储必须一致（`normalize_takes` 的契约）。
    assert_eq!(
        clips[0].active_take().source_path.as_deref(),
        Some("source-7")
    );
}

/// 源已经从文档里消失 ⇒ 一个字节都不借（否则会把失效的采样重新挂上去）。
#[test]
fn a_source_that_left_the_document_is_not_inherited() {
    let host = item(
        "a",
        1.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let previous = assemble(std::slice::from_ref(&host), &[row(7, 1.0, 2.0)]).clips;
    let mut moved = host.clone();
    moved.start_sec = 5.0;
    let mut clips = assemble(std::slice::from_ref(&moved), &[]).clips;
    assert_eq!(inherit_media(&mut clips, &previous, &BTreeSet::new()), 0);
    assert!(clips[0].source_path.is_none());
}

/// 用户换了 active take ⇒ 不许借（那是 `take_switched`，必须报出来而不是掩盖）。
#[test]
fn a_switched_take_never_inherits_the_previous_sampling() {
    let host = item(
        "a",
        1.0,
        2.0,
        vec![take(
            "t1",
            geometry(0.0, 2.0, Some(9.0), None, false, false),
        )],
    );
    let previous = assemble(std::slice::from_ref(&host), &[row(7, 1.0, 2.0)]).clips;
    let mut switched = host.clone();
    switched.start_sec = 5.0;
    switched.takes = vec![take(
        "t2",
        geometry(0.0, 2.0, Some(9.0), None, false, false),
    )];
    let mut clips = assemble(std::slice::from_ref(&switched), &[]).clips;
    let live: BTreeSet<String> = ["source-7".to_string()].into_iter().collect();
    assert_eq!(inherit_media(&mut clips, &previous, &live), 0);
    assert!(clips[0].source_path.is_none());
}

/// **不变量：一次装配发布不可能把已经发布的淡变抹成 0。**
///
/// 【现场原形】REAPER ARA：拖动 item 期间 `[ara] item map` 每秒跑 4.5 次，每次都是
/// 一次完整的装配发布。装配的输入里没有淡变字段 ⇒ 每条 clip 都从 `fade_*=0` 重新
/// 出生；淡变随后由 `project_ui_fades_locked` 补回，而它只在宿主几何缓存这一轮有效
/// 时才说话 —— 缓存恰被这次发布推进的 `revision` 作废。于是**所有** clip 的淡变包络
/// 同时闪回 0 长度。这条用例钉住「装配不是淡变的权威」。
#[test]
fn an_assembly_publish_never_zeros_a_fade() {
    let host = item(
        "a",
        1.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    // 上一轮已发布的那一份：用户把淡入调成 0.25 s、自动淡出 0.5 s，还有曲率与 S。
    let mut previous = assemble(std::slice::from_ref(&host), &[row(7, 1.0, 2.0)]).clips;
    previous[0].fade_in_sec = 0.25;
    previous[0].auto_fade_out_sec = 0.5;
    previous[0].fade_in_shape = 3.0;
    previous[0].fade_in_dir = -0.4;
    previous[0].fade_in_s = 0.7;
    previous[0].snap_offset_sec = 0.125;
    // 这一轮：item 挪了 0.5 s（清单每一代都在变），装配重跑一次。
    let mut moved = host.clone();
    moved.start_sec = 1.5;
    let mut clips = assemble(std::slice::from_ref(&moved), &[row(7, 1.5, 2.0)]).clips;
    assert_eq!(clips[0].fade_in_sec, 0.0, "先确认装配这一轮真的给的是 0");
    assert_eq!(inherit_presentation(&mut clips, &previous), 1);
    assert_eq!(clips[0].fade_in_sec, 0.25);
    assert_eq!(clips[0].auto_fade_out_sec, 0.5);
    assert_eq!(clips[0].fade_in_shape, 3.0);
    assert_eq!(clips[0].fade_in_dir, -0.4);
    assert_eq!(clips[0].fade_in_s, 0.7);
    // 几何仍然取这一轮的 item，不是上一轮的。
    assert_eq!(clips[0].start_sec, 1.5);
}

/// **不变量：吸附偏移与淡变同一条纪律。**
///
/// 【为什么单独一条】它是同一批「UI 专用的宿主装饰」里的另一个成员，丢失机理完全
/// 相同（装配不产出、投影补、投影缺席就归 0）。把它留在淡变之外，下一个改动就会
/// 把它重新弄丢 —— 而它的表现（吸附点跳回片段起点）与淡变毫无关系，极难归因。
#[test]
fn the_snap_offset_survives_the_same_rebuild() {
    let host = item(
        "a",
        0.0,
        4.0,
        vec![take("t", geometry(0.0, 4.0, Some(9.0), None, false, false))],
    );
    let mut previous = assemble(std::slice::from_ref(&host), &[row(1, 0.0, 4.0)]).clips;
    previous[0].snap_offset_sec = 0.75;
    let mut clips = assemble(std::slice::from_ref(&host), &[row(1, 0.0, 4.0)]).clips;
    assert_eq!(clips[0].snap_offset_sec, 0.0);
    assert_eq!(inherit_presentation(&mut clips, &previous), 1);
    assert_eq!(clips[0].snap_offset_sec, 0.75);
}

/// 上一轮没有这条 clip（新粘贴 / 新分割）⇒ 一个字段都不借，也不能 panic。
#[test]
fn a_clip_with_no_published_history_inherits_nothing() {
    let host = item(
        "a",
        0.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let mut clips = assemble(std::slice::from_ref(&host), &[row(1, 0.0, 2.0)]).clips;
    clips[0].fade_in_sec = 0.3;
    assert_eq!(inherit_presentation(&mut clips, &[]), 0);
    assert_eq!(clips[0].fade_in_sec, 0.3, "没有上一轮就原样保留装配产物");
}
/// 这一轮已经有源 ⇒ 一个字段都不覆盖（装配给出的源是权威）。
#[test]
fn an_assembled_source_is_never_overwritten() {
    let host = item(
        "a",
        1.0,
        2.0,
        vec![take("t", geometry(0.0, 2.0, Some(9.0), None, false, false))],
    );
    let previous = assemble(std::slice::from_ref(&host), &[row(7, 1.0, 2.0)]).clips;
    let mut clips = assemble(std::slice::from_ref(&host), &[row(9, 1.0, 2.0)]).clips;
    assert_eq!(clips[0].source_path.as_deref(), Some("source-9"));
    let live: BTreeSet<String> = ["source-7".to_string()].into_iter().collect();
    assert_eq!(inherit_media(&mut clips, &previous, &live), 0);
    assert_eq!(clips[0].source_path.as_deref(), Some("source-9"));
}
