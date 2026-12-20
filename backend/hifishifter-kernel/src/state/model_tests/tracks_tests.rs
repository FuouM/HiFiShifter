use super::*;

#[test]
fn track_color_rotation_starts_with_gray_and_cycles() {
    // 调色板以灰色开头（与前端取色器顺序一致：灰→蓝→紫→绿→橙→
    // 粉→洋红→黄→红）：新建工程的初始 Main 轨道 = palette[0]（灰）。
    let mut tl = TimelineState::default();
    assert_eq!(tl.tracks[0].color, track_palette_color(0));
    assert_eq!(tl.tracks[0].color, "#74787e");

    // 「添加轨道」按当前轨道总数轮转：蓝 → 紫 → … → 红 → 灰 → 蓝…
    // 验证前 12 条新轨道（覆盖完整一轮 + 回到灰色后再出发）。
    let mut ids = Vec::new();
    for i in 1..=12 {
        let id = tl.add_track(Some(format!("T{i}")), None, None);
        let color = tl.tracks.iter().find(|t| t.id == id).unwrap().color.clone();
        let expected = track_palette_color(i); // Main 已占 index 0
        assert_eq!(color, expected, "add_track #{i} 的颜色");
        ids.push(id);
    }

    // 完整一轮：第 9 条新轨道回到灰色（palette 长度 = 9）。
    assert_eq!(
        tl.tracks.iter().find(|t| t.id == ids[8]).unwrap().color,
        "#74787e"
    );
    // 第 10 条新轨道重新从蓝色开始。
    assert_eq!(
        tl.tracks.iter().find(|t| t.id == ids[9]).unwrap().color,
        "#4a8fd1"
    );
}

// ── 批量建轨道（目录导入的"为每个文件夹创建轨道组"）──────────────────

fn node(name: &str, parent_index: Option<usize>) -> TrackTreeNode {
    TrackTreeNode {
        name: name.to_string(),
        parent_index,
    }
}

/// 新建工程自带一条 Main 根轨道，测试里先清空以便下标可预期。
fn empty_timeline() -> TimelineState {
    let mut tl = TimelineState::default();
    tl.tracks.clear();
    tl
}

fn name_of(tl: &TimelineState, id: &str) -> String {
    tl.tracks
        .iter()
        .find(|t| t.id == id)
        .map(|t| t.name.clone())
        .unwrap_or_else(|| panic!("轨道不存在: {id}"))
}

fn parent_of(tl: &TimelineState, id: &str) -> Option<String> {
    tl.tracks
        .iter()
        .find(|t| t.id == id)
        .and_then(|t| t.parent_id.clone())
}

#[test]
fn add_track_tree_builds_the_nested_tree_in_dfs_order() {
    let mut tl = empty_timeline();
    // Takes 是根；take_01 挂在它下面；Sub 也挂在它下面；deep 挂在 Sub 下面。
    let ids = tl.add_track_tree(
        &[
            node("Takes", None),
            node("take_01", Some(0)),
            node("Sub", Some(0)),
            node("deep", Some(2)),
        ],
        None,
    );
    assert_eq!(ids.len(), 4);
    assert_eq!(name_of(&tl, &ids[0]), "Takes");
    assert_eq!(parent_of(&tl, &ids[0]), None);
    assert_eq!(parent_of(&tl, &ids[1]), Some(ids[0].clone()));
    assert_eq!(parent_of(&tl, &ids[2]), Some(ids[0].clone()));
    assert_eq!(parent_of(&tl, &ids[3]), Some(ids[2].clone()));

    // Vec 顺序 == DFS 显示顺序：Takes → take_01 → Sub → deep。
    let order: Vec<String> = tl.tracks.iter().map(|t| t.name.clone()).collect();
    assert_eq!(order, vec!["Takes", "take_01", "Sub", "deep"]);
    // 选中第一条根轨道（而不是"最后建的那条"）。
    assert_eq!(tl.selected_track_id, Some(ids[0].clone()));
}

#[test]
fn add_track_tree_inserts_roots_at_the_requested_position() {
    let mut tl = empty_timeline();
    let first = tl.add_track(Some("A".into()), None, None);
    let second = tl.add_track(Some("B".into()), None, None);
    // 在 A 之后（根级下标 1）插入两棵新树。
    let ids = tl.add_track_tree(
        &[
            node("F1", None),
            node("f1_child", Some(0)),
            node("F2", None),
        ],
        Some(1),
    );
    let order: Vec<String> = tl.tracks.iter().map(|t| t.name.clone()).collect();
    // F1 的整棵子树在 F2 之前 —— 第二条根轨道紧随第一条，而不是被插进它的子树里。
    assert_eq!(order, vec!["A", "F1", "f1_child", "F2", "B"]);
    assert_eq!(name_of(&tl, &first), "A");
    assert_eq!(name_of(&tl, &second), "B");
    assert_eq!(parent_of(&tl, &ids[1]), Some(ids[0].clone()));
    assert_eq!(parent_of(&tl, &ids[2]), None);
}

#[test]
fn add_track_tree_treats_forward_parent_reference_as_root() {
    let mut tl = empty_timeline();
    // 父下标指向自己之后（悬空）：必须退化成根轨道，而不是建出断链。
    // `normalize_track_vec` 的孤儿修复会兜住，但这里从源头就不该产生悬空。
    let ids = tl.add_track_tree(&[node("orphan", Some(3)), node("real", None)], None);
    assert_eq!(parent_of(&tl, &ids[0]), None);
    assert_eq!(parent_of(&tl, &ids[1]), None);
}

#[test]
fn add_track_tree_on_empty_input_is_a_noop() {
    let mut tl = empty_timeline();
    assert!(tl.add_track_tree(&[], None).is_empty());
    assert!(tl.tracks.is_empty());
}

// ─── 轨道顺序单一事实来源（normalize_track_vec 不变式） ───

fn track_ids_in_vec_order(timeline: &TimelineState) -> Vec<String> {
    timeline.tracks.iter().map(|t| t.id.clone()).collect()
}

#[test]
fn move_root_track_reorders_vec_and_sibling_ranks() {
    let mut tl = TimelineState::default(); // 预置 Main 根轨道
    let a = tl.tracks[0].id.clone();
    let b = tl.add_track(Some("B".into()), None, None);
    let c = tl.add_track(Some("C".into()), None, None);
    assert_eq!(
        track_ids_in_vec_order(&tl),
        vec![a.clone(), b.clone(), c.clone()]
    );

    // 把 C 拖到第一位（同级 index 0，不含自身计数）。
    tl.move_track(&c, 0, None);
    assert_eq!(
        track_ids_in_vec_order(&tl),
        vec![c.clone(), a.clone(), b.clone()],
        "Vec 顺序必须立即反映拖拽结果（REAPER 导出按 Vec 序）"
    );
    // 同级序号连续、与 Vec 顺序一致。
    let orders: Vec<i32> = tl.tracks.iter().map(|t| t.order).collect();
    assert_eq!(orders, vec![0, 1, 2]);
    assert_eq!(tl.next_track_order, 4);

    // 拖回中间位。
    tl.move_track(&c, 1, None);
    assert_eq!(track_ids_in_vec_order(&tl), vec![a, c, b]);
}

#[test]
fn move_child_between_parents_keeps_dfs_vec_invariant() {
    let mut tl = TimelineState::default();
    let a = tl.tracks[0].id.clone();
    let b = tl.add_track(Some("B".into()), None, None);
    let a1 = tl.add_track(Some("A1".into()), Some(a.clone()), None);
    // DFS：A, A1, B。
    assert_eq!(
        track_ids_in_vec_order(&tl),
        vec![a.clone(), a1.clone(), b.clone()]
    );

    // 把 A1 拖到 B 之下（B 的子级末尾）。
    tl.move_track(&a1, 0, Some(b.clone()));
    // DFS：A, B, A1 —— 子轨道物理紧跟其父轨道。
    assert_eq!(track_ids_in_vec_order(&tl), vec![a, b, a1.clone()]);
    // 同级序号按各自 parent 独立编号。
    assert_eq!(tl.tracks.iter().find(|t| t.id == a1).unwrap().order, 0);
}

#[test]
fn duplicate_child_track_places_clone_after_source_without_order_collision() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    let s1 = tl.add_track(Some("S1".into()), Some(root.clone()), None);
    let s2 = tl.add_track(Some("S2".into()), Some(root.clone()), None);
    assert_eq!(
        track_ids_in_vec_order(&tl),
        vec![root.clone(), s1.clone(), s2.clone()]
    );

    let clone = tl.duplicate_track(&s1);
    assert_eq!(clone.len(), 1);
    let clone_id = &clone[0];
    // 克隆紧贴源轨道之后，且同级序号互不冲突（旧实现"源后整体 +1"在
    // 拖拽重排后的稀疏 order 上会产生重复序号）。
    assert_eq!(
        track_ids_in_vec_order(&tl),
        vec![root.clone(), s1.clone(), clone_id.clone(), s2.clone()]
    );
    let ranks: Vec<i32> = tl
        .tracks
        .iter()
        .filter(|t| t.parent_id.as_deref() == Some(root.as_str()))
        .map(|t| t.order)
        .collect();
    assert_eq!(ranks, vec![0, 1, 2]);
}

#[test]
fn duplicate_root_subtree_places_clone_group_after_source() {
    let mut tl = TimelineState::default();
    let a = tl.tracks[0].id.clone();
    let a_child = tl.add_track(Some("A1".into()), Some(a.clone()), None);
    let b = tl.add_track(Some("B".into()), None, None);

    let clones = tl.duplicate_track(&a);
    let a_copy = clones[0].clone();
    let a1_copy = clones[1].clone();
    // DFS：A, A1, A(Copy), A1(Copy), B —— 克隆子树整块插在源根之后。
    assert_eq!(
        track_ids_in_vec_order(&tl),
        vec![a.clone(), a_child, a_copy, a1_copy, b]
    );
}

#[test]
fn remove_track_closes_sibling_ranks_and_keeps_vec_invariant() {
    let mut tl = TimelineState::default();
    let a = tl.tracks[0].id.clone();
    let b = tl.add_track(Some("B".into()), None, None);
    let c = tl.add_track(Some("C".into()), None, None);
    tl.move_track(&c, 0, None); // Vec: C, A, B

    tl.remove_track(&a);
    assert_eq!(track_ids_in_vec_order(&tl), vec![c.clone(), b.clone()]);
    let orders: Vec<i32> = tl.tracks.iter().map(|t| t.order).collect();
    assert_eq!(orders, vec![0, 1], "删除后同级序号必须闭合空洞");
}

#[test]
fn normalize_repairs_orphan_parent_as_root() {
    let mut tl = TimelineState::default();
    let a = tl.tracks[0].id.clone();
    // 直接构造孤儿数据（parent 指向不存在的轨道）。
    tl.tracks.push(crate::state::Track {
        id: "orphan_t".to_string(),
        name: "Orphan".to_string(),
        parent_id: Some("missing_parent".to_string()),
        order: 0,
        muted: false,
        solo: false,
        volume: 1.0,
        compose_enabled: false,
        pitch_analysis_algo: PitchAnalysisAlgo::default(),
        color: "#888888".to_string(),
    });
    tl.normalize_track_vec();
    assert_eq!(track_ids_in_vec_order(&tl), vec![a, "orphan_t".to_string()]);
    // 悬空 parent_id 修复为 None（真根）：visual_track_ids 与
    // build_track_payload 才能与 Vec 顺序一致地呈现该轨道。
    assert_eq!(tl.tracks[1].parent_id, None);
    // 修复为真根后与既有根同级连续编号（sibling_rank 按 None 键累计，
    // Main=0、孤儿=1）。
    assert_eq!(tl.tracks[1].order, 1, "孤儿作为真根同级连续编号");
    // 三处消费者的不变式：payload 顺序 == Vec 顺序。
    let payload_ids = build_track_payload(&tl.tracks)
        .iter()
        .map(|t| t.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(payload_ids, track_ids_in_vec_order(&tl));
}

#[test]
fn add_track_with_index_inserts_at_display_position() {
    let mut tl = TimelineState::default();
    let a = tl.tracks[0].id.clone();
    let b = tl.add_track(Some("B".into()), None, None);
    let inserted = tl.add_track(Some("New".into()), None, Some(1));
    assert_eq!(
        track_ids_in_vec_order(&tl),
        vec![a, inserted, b],
        "指定插入位时新轨道落在该显示位"
    );
}
