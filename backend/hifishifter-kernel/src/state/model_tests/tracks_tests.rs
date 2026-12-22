use super::*;

#[test]
fn track_color_rotation_starts_with_gray_and_cycles() {
    // The palette starts with gray (frontend picker order: gray, blue, purple, green, orange,
    // pink, magenta, yellow, red): a new project's initial Main track = palette[0] (gray).
    let mut tl = TimelineState::default();
    assert_eq!(tl.tracks[0].color, track_palette_color(0));
    assert_eq!(tl.tracks[0].color, "#74787e");

    // "Add track" rotates by the current track count: blue, purple, ..., red, gray, blue, ...
    // Verify the first 12 new tracks (a full round plus restarting after gray).
    let mut ids = Vec::new();
    for i in 1..=12 {
        let id = tl.add_track(Some(format!("T{i}")), None, None);
        let color = tl.tracks.iter().find(|t| t.id == id).unwrap().color.clone();
        let expected = track_palette_color(i); // Main already holds index 0
        assert_eq!(color, expected, "add_track #{i} 的颜色");
        ids.push(id);
    }

    // A full round: the 9th new track returns to gray (palette length = 9).
    assert_eq!(
        tl.tracks.iter().find(|t| t.id == ids[8]).unwrap().color,
        "#74787e"
    );
    assert_eq!(
        tl.tracks.iter().find(|t| t.id == ids[9]).unwrap().color,
        "#4a8fd1"
    );
}

// Bulk track creation (directory import's "create a track group per folder").

fn node(name: &str, parent_index: Option<usize>) -> TrackTreeNode {
    TrackTreeNode {
        name: name.to_string(),
        parent_index,
    }
}

/// A new project has one Main root track; clear it first so indices are predictable.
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
    // Takes is the root; take_01 and Sub hang under it; deep hangs under Sub.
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

    // Vec order == DFS display order: Takes -> take_01 -> Sub -> deep.
    let order: Vec<String> = tl.tracks.iter().map(|t| t.name.clone()).collect();
    assert_eq!(order, vec!["Takes", "take_01", "Sub", "deep"]);
    assert_eq!(tl.selected_track_id, Some(ids[0].clone()));
}

#[test]
fn add_track_tree_inserts_roots_at_the_requested_position() {
    let mut tl = empty_timeline();
    let first = tl.add_track(Some("A".into()), None, None);
    let second = tl.add_track(Some("B".into()), None, None);
    // Insert two new trees after A (root index 1).
    let ids = tl.add_track_tree(
        &[
            node("F1", None),
            node("f1_child", Some(0)),
            node("F2", None),
        ],
        Some(1),
    );
    let order: Vec<String> = tl.tracks.iter().map(|t| t.name.clone()).collect();
    // F1's whole subtree precedes F2: the second root follows the first, not inside its subtree.
    assert_eq!(order, vec!["A", "F1", "f1_child", "F2", "B"]);
    assert_eq!(name_of(&tl, &first), "A");
    assert_eq!(name_of(&tl, &second), "B");
    assert_eq!(parent_of(&tl, &ids[1]), Some(ids[0].clone()));
    assert_eq!(parent_of(&tl, &ids[2]), None);
}

#[test]
fn add_track_tree_treats_forward_parent_reference_as_root() {
    let mut tl = empty_timeline();
    // A parent index pointing after itself (dangling) must degrade to a root track, not a broken
    // chain; `normalize_track_vec` would repair orphans, but none should be created here.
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

// Single source of truth for track order (`normalize_track_vec` invariants).

fn track_ids_in_vec_order(timeline: &TimelineState) -> Vec<String> {
    timeline.tracks.iter().map(|t| t.id.clone()).collect()
}

#[test]
fn move_root_track_reorders_vec_and_sibling_ranks() {
    let mut tl = TimelineState::default(); // preset Main root track
    let a = tl.tracks[0].id.clone();
    let b = tl.add_track(Some("B".into()), None, None);
    let c = tl.add_track(Some("C".into()), None, None);
    assert_eq!(
        track_ids_in_vec_order(&tl),
        vec![a.clone(), b.clone(), c.clone()]
    );

    // Drag C to the first position (sibling index 0, own count excluded).
    tl.move_track(&c, 0, None);
    assert_eq!(
        track_ids_in_vec_order(&tl),
        vec![c.clone(), a.clone(), b.clone()],
        "Vec 顺序必须立即反映拖拽结果（REAPER 导出按 Vec 序）"
    );
    let orders: Vec<i32> = tl.tracks.iter().map(|t| t.order).collect();
    assert_eq!(orders, vec![0, 1, 2]);
    assert_eq!(tl.next_track_order, 4);

    tl.move_track(&c, 1, None);
    assert_eq!(track_ids_in_vec_order(&tl), vec![a, c, b]);
}

#[test]
fn move_child_between_parents_keeps_dfs_vec_invariant() {
    let mut tl = TimelineState::default();
    let a = tl.tracks[0].id.clone();
    let b = tl.add_track(Some("B".into()), None, None);
    let a1 = tl.add_track(Some("A1".into()), Some(a.clone()), None);
    assert_eq!(
        track_ids_in_vec_order(&tl),
        vec![a.clone(), a1.clone(), b.clone()]
    );

    // Drag A1 under B (end of B's children).
    tl.move_track(&a1, 0, Some(b.clone()));
    // DFS: A, B, A1: a child track physically follows its parent.
    assert_eq!(track_ids_in_vec_order(&tl), vec![a, b, a1.clone()]);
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
    // The clone sits right after the source with non-conflicting sibling ranks (the old "shift
    // everything after the source by +1" produced duplicates on sparse orders after drag reorder).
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
    // DFS: A, A1, A(Copy), A1(Copy), B: the cloned subtree is inserted whole after the source root.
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
    // Build orphan data directly (parent points to a nonexistent track).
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
    // A dangling parent_id is repaired to None (true root) so visual_track_ids and
    // build_track_payload present the track consistently with the Vec order.
    assert_eq!(tl.tracks[1].parent_id, None);
    // After repair it is numbered contiguously with the existing roots (sibling_rank counts by
    // the None key: Main=0, orphan=1).
    assert_eq!(tl.tracks[1].order, 1, "孤儿作为真根同级连续编号");
    // Invariant of the three consumers: payload order == Vec order.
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
