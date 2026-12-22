use super::*;
use crate::editor::param_authority::{compose_root_view, ParamAuthority, RootBaseline};

/// A baseline with nothing edited (60 on every frame).
fn baseline(count: usize) -> RootBaseline {
    RootBaseline {
        frame_period_ms: 5.0,
        pitch_orig: vec![60.0; count],
        dyn_orig: Vec::new(),
        tension_orig: Vec::new(),
        pitch_key: Some("k".into()),
        dyn_key: None,
        ready: true,
        revision: 1,
        analysis_pending: false,
        ..Default::default()
    }
}

fn clip(start: f64, len: f64, source_start: f64, source_len: f64, rate: f64) -> ClipGeometry {
    ClipGeometry {
        key: GeometryKey::clip("clip"),
        root: "root".into(),
        project_start: start,
        project_duration: len,
        source_start,
        source_duration: source_len,
        rate,
        reversed: false,
        loop_enabled: false,
        source_id: "src".into(),
        last_seen_epoch: 0,
    }
}

fn authority_with_run() -> ParamAuthority {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0; 20], &[true; 20], 0.0)
        .unwrap();
    authority
}

fn delta(old: &ClipGeometry, new: &ClipGeometry) -> GeometryDelta {
    GeometryDelta::from_geometry(old, new, 0).unwrap()
}

/// A real `Clip` through the product's own deserialization + materialization path.
fn clip_from(value: serde_json::Value) -> Clip {
    let mut clip: Clip = serde_json::from_value(value).unwrap();
    clip.normalize_takes();
    clip
}

/// Looping-source item: 10 s of media, source window always `[anchor, media end)` regardless of
/// item length.
fn loop_item(length: f64) -> Clip {
    clip_from(serde_json::json!({
        "id": "ara-item-{A}", "track_id": "root", "name": "vocal",
        "start_sec": 0.0, "length_sec": length,
        "takes": [{
            "id": "take", "name": "vocal", "source_path": "src",
            "source_start_sec": 0.0, "source_end_sec": 10.0,
            "playback_rate": 1.0, "duration_sec": 10.0, "loop_enabled": true
        }]
    }))
}

fn geometry_of(clip: &Clip) -> ClipGeometry {
    ClipGeometry::from_clip(clip, "root", GeometryKey::item("{A}"))
}

/// A split is not a compression. With a looping source (`B_LOOPSRC=1`, the REAPER default) the
/// source window does not shrink with the item; the old quotient rate went 1.0 -> 2.0 after a
/// split and was classified as a Stretch. The right outcome with the lock on is no delta.
#[test]
fn a_loop_source_split_is_not_a_stretch() {
    let parent = loop_item(10.0);
    let mut left = parent.clone();
    left.length_sec = 5.0;
    let (old, new) = (geometry_of(&parent), geometry_of(&left));
    assert_eq!(old.rate, 1.0, "倍率取宿主读数");
    assert_eq!(new.rate, 1.0, "分割不改变播放倍率");
    assert_eq!(
        new.source_duration, old.source_duration,
        "循环源的源窗口不随长度收缩 —— 正是它让'除出来的倍率'失真"
    );
    assert!(
        GeometryDelta::from_geometry(&old, &new, 0).is_none(),
        "分割不是拉伸：{old:?} -> {new:?}"
    );
}

/// Trimming the right edge of the same item likewise leaves the curve in place.
#[test]
fn a_loop_source_trim_is_not_a_stretch() {
    let parent = loop_item(10.0);
    let mut trimmed = parent.clone();
    trimmed.length_sec = 7.5;
    assert!(
        GeometryDelta::from_geometry(&geometry_of(&parent), &geometry_of(&trimmed), 0).is_none()
    );
}

/// A real stretch (host changes `D_PLAYRATE` and the length) must still scale the curve:
/// 1.0x -> 0.5x and 10 s -> 20 s doubles the curve spacing (guards against treating a real
/// stretch as a trim).
#[test]
fn a_real_stretch_of_a_loop_source_still_scales_the_curve() {
    let parent = loop_item(10.0);
    let mut stretched = parent.clone();
    stretched.length_sec = 20.0;
    stretched.playback_rate = 0.5;
    let (old, new) = (geometry_of(&parent), geometry_of(&stretched));
    assert_eq!(old.rate, 1.0);
    assert_eq!(new.rate, 0.5);
    let mut authority = authority_with_run();
    let before = authority.roots["root"].runs["pitch_edit"][0]
        .placement
        .seconds_per_frame;
    let delta = GeometryDelta::from_geometry(&old, &new, 0).expect("拉伸必须被识别");
    assert!(matches!(delta.op, GeometryOp::Stretch { .. }), "{delta:?}");
    apply_geometry_transaction(&mut authority, &[delta]).unwrap();
    let run = &authority.roots["root"].runs["pitch_edit"][0];
    assert!(
        (run.placement.seconds_per_frame - before * 2.0).abs() < 1e-9,
        "帧间距必须按新旧时长比放大：{} -> {}",
        before,
        run.placement.seconds_per_frame
    );
}

/// Splitting a non-looping item also moves nothing (guard: the looping-source fix must not
/// loosen this).
#[test]
fn a_plain_split_is_not_a_stretch_either() {
    let parent = clip_from(serde_json::json!({
        "id": "ara-item-{A}", "track_id": "root", "name": "vocal",
        "start_sec": 0.0, "length_sec": 10.0,
        "takes": [{
            "id": "take", "source_path": "src", "source_start_sec": 0.0,
            "source_end_sec": 10.0, "playback_rate": 1.0, "duration_sec": 10.0
        }]
    }));
    let mut left = parent.clone();
    left.length_sec = 5.0;
    left.takes[0].source_end_sec = 5.0;
    left.source_end_sec = 5.0;
    assert!(GeometryDelta::from_geometry(&geometry_of(&parent), &geometry_of(&left), 0).is_none());
}

/// A split itself moves nothing: after it the host gives two new clips (half the source window
/// each) while runs live in project time, so nothing needs processing. Judged by
/// `compose_root_view` being frame-equal before and after.
#[test]
fn a_split_moves_nothing_and_needs_no_lineage() {
    let mut authority = authority_with_run();
    let before = compose_root_view("root", &authority, &baseline(20), 0);
    // The host cuts [0.0, 0.2) into [0.0, 0.1) and [0.1, 0.2): two new clips, half the source
    // each. They share no content window with the parent, so the journal does not pair them
    // into a Move; asserted explicitly below.
    let parent = clip(0.0, 0.2, 0.0, 0.2, 1.0);
    let left = clip(0.0, 0.1, 0.0, 0.1, 1.0);
    let right = clip(0.1, 0.1, 0.1, 0.1, 1.0);
    assert!(
        GeometryDelta::from_geometry(&parent, &left, 0).is_none(),
        "分割出的左半段不能被当成一次裁剪之外的几何事件"
    );
    assert!(
        GeometryDelta::from_geometry(&parent, &right, 0).is_none(),
        "分割出的右半段同理"
    );
    let report = apply_geometry_transaction(&mut authority, &[]).unwrap();
    assert!(report.is_empty(), "没有 delta 就不该有任何搬运");
    let after = compose_root_view("root", &authority, &baseline(20), 0);
    assert_eq!(
        before.params.pitch_edit, after.params.pitch_edit,
        "分割前后曲线必须逐帧相等"
    );
    assert_eq!(authority.revision, before.authority_revision);
}

/// Dragging the right half after a split: only the right half's line follows; the left stays.
/// Split (nothing changes) and move (only the right segment shifts, and the run crossing the
/// split point is cut cleanly) are verified separately.
#[test]
fn moving_one_half_after_a_split_leaves_the_other_half_in_place() {
    let mut authority = ParamAuthority::default();
    // Pin the frame period: the window arithmetic below is in 10 ms units.
    authority.frame_period_ms = 10.0;
    // A run across the split point: project [0.0, 0.3), 30 frames x 10 ms.
    authority
        .write_range("root", "pitch", 0, &[61.0; 30], &[true; 30], 0.0)
        .unwrap();
    // The host splits at 0.1 s; the right half [0.1, 0.2) is dragged to [0.4, 0.5).
    let old = clip(0.1, 0.1, 0.1, 0.1, 1.0);
    let new = clip(0.4, 0.1, 0.1, 0.1, 1.0);
    apply_geometry_transaction(&mut authority, &[delta(&old, &new)]).unwrap();

    let runs = &authority.roots["root"].runs["pitch_edit"];
    // The left half (up to the split point) must stay put.
    let head = runs
        .iter()
        .find(|run| run.placement.start_sec.abs() < 1e-9)
        .expect("左半段必须留在原位");
    // Cut by cell: the 0.10 cell belongs to the moved segment, the 0.20 cell does not (it is
    // the first cell after the dragged window).
    assert_eq!(head.values, vec![61.0; 10], "[0.00, 0.09] 共 10 格");
    // The right half must appear at the new position.
    let moved = runs
        .iter()
        .find(|run| (run.placement.start_sec - 0.4).abs() < 1e-9)
        .expect("右半段必须跟着素材走");
    // The moved part is the 10 cells covered by [0.10, 0.20); a closed interval would also
    // carry the 0.20 cell, the first cell of the next material.
    assert_eq!(moved.values, vec![61.0; 10], "[0.10, 0.19] 共 10 格");
    // No ghost may remain at the old position.
    assert!(
        !runs
            .iter()
            .any(|run| (run.placement.start_sec - 0.1).abs() < 1e-9),
        "搬走的那一段不能在旧位置留残影"
    );
    // The part after 0.2 s (outside the dragged window) must stay, including the 0.20 cell:
    // the first cell of the next material must not follow.
    let tail = runs
        .iter()
        .find(|run| (run.placement.start_sec - 0.2).abs() < 1e-9)
        .expect("窗口之外的尾巴必须留在原位");
    assert_eq!(tail.values, vec![61.0; 10], "[0.20, 0.29] 共 10 格");
}

#[test]
fn move_only_changes_placement() {
    let old = clip(0.0, 0.1, 0.0, 0.1, 1.0);
    let new = clip(0.02, 0.1, 0.0, 0.1, 1.0);
    let mut authority = authority_with_run();
    let values = authority.roots["root"].runs["pitch_edit"][0].values.clone();
    let report = apply_geometry_transaction(&mut authority, &[delta(&old, &new)]).unwrap();
    assert_eq!(report.affected_runs, 1);
    assert_eq!(authority.roots["root"].runs["pitch_edit"][0].values, values);
    assert!(
        (authority.roots["root"].runs["pitch_edit"][0]
            .placement
            .start_sec
            - 0.02)
            .abs()
            < 1e-9
    );
}

#[test]
fn partial_move_splits_into_outside_and_moved_segments() {
    let old = clip(0.0, 0.03, 0.0, 0.03, 1.0);
    let new = clip(0.05, 0.03, 0.0, 0.03, 1.0);
    let mut authority = authority_with_run();
    apply_geometry_transaction(&mut authority, &[delta(&old, &new)]).unwrap();
    let runs = &authority.roots["root"].runs["pitch_edit"];
    assert!(runs.len() >= 2, "run must split at the clip boundary");
    assert!(runs
        .iter()
        .any(|run| (run.placement.start_sec - 0.05).abs() < 1e-9));
}

#[test]
fn stretch_scales_placement_but_not_values() {
    let old = clip(0.0, 0.1, 0.0, 0.1, 1.0);
    let new = clip(0.0, 0.2, 0.0, 0.1, 0.5);
    let mut authority = authority_with_run();
    let values = authority.roots["root"].runs["pitch_edit"][0].values.clone();
    apply_geometry_transaction(&mut authority, &[delta(&old, &new)]).unwrap();
    let run = authority.roots["root"].runs["pitch_edit"]
        .iter()
        .find(|run| run.placement.start_sec.abs() < 1e-9)
        .unwrap();
    assert_eq!(run.values, values);
    assert!((run.placement.seconds_per_frame - 0.01).abs() < 1e-9);
}

#[test]
fn target_window_is_cleared_before_moved_runs_are_inserted() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0; 10], &[true; 10], 0.0)
        .unwrap();
    authority
        .write_range("root", "dyn", 50, &[0.75; 10], &[true; 10], -1.0)
        .unwrap();
    let old = clip(0.0, 0.05, 0.0, 0.05, 1.0);
    let new = clip(0.25, 0.05, 0.0, 0.05, 1.0);
    apply_geometry_transaction(&mut authority, &[delta(&old, &new)]).unwrap();
    let view = crate::editor::param_authority::compose_root_view(
        "root",
        &authority,
        &crate::editor::param_authority::RootBaseline {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0; 120],
            dyn_orig: vec![],
            tension_orig: vec![],
            pitch_key: Some("k".into()),
            dyn_key: None,
            ready: true,
            revision: 1,
            analysis_pending: false,

            ..Default::default()
        },
        0,
    );
    assert_eq!(
        view.params.extra_curves["dyn"][50], -1.0,
        "target old edit must be cleared"
    );
    assert_eq!(view.params.pitch_edit[50], 61.0);
}

#[test]
fn trim_split_reverse_and_loop_do_not_mutate_authority() {
    let authority = authority_with_run();
    let before = authority.content_hash();
    let old = clip(0.0, 0.05, 0.0, 0.05, 1.0);
    let trim = clip(0.01, 0.03, 0.01, 0.03, 1.0);
    let reverse = ClipGeometry {
        reversed: true,
        ..old.clone()
    };
    let looped = ClipGeometry {
        loop_enabled: true,
        ..old.clone()
    };
    let deltas = vec![
        GeometryDelta::from_geometry(&old, &trim, 0),
        GeometryDelta::from_geometry(&old, &reverse, 1),
        GeometryDelta::from_geometry(&old, &looped, 2),
    ];
    for delta in deltas {
        assert!(delta.is_none());
    }
    assert_eq!(authority.content_hash(), before);
}

#[test]
fn cross_root_move_moves_runs_between_roots() {
    let old = clip(0.0, 0.1, 0.0, 0.1, 1.0);
    let new = ClipGeometry {
        root: "other".into(),
        ..old.clone()
    };
    let mut authority = authority_with_run();
    apply_geometry_transaction(&mut authority, &[delta(&old, &new)]).unwrap();
    assert!(authority
        .roots
        .get("root")
        .is_none_or(|root| !root.has_edits("pitch_edit")));
    assert!(authority.roots["other"].has_edits("pitch_edit"));
}

#[test]
fn copy_maps_window_and_clears_target() {
    let mut authority = authority_with_run();
    let before = authority.content_hash();
    let report = copy_geometry_window(
        &mut authority,
        "root",
        GeometryWindow::new(0.0, 0.03),
        "root",
        GeometryWindow::new(0.10, 0.03),
    )
    .unwrap();
    assert_eq!(report.affected_runs, 1);
    assert_ne!(authority.content_hash(), before);
    let view = crate::editor::param_authority::compose_root_view(
        "root",
        &authority,
        &crate::editor::param_authority::RootBaseline {
            frame_period_ms: 5.0,
            pitch_orig: vec![60.0; 40],
            dyn_orig: vec![],
            tension_orig: vec![],
            pitch_key: Some("k".into()),
            dyn_key: None,
            ready: true,
            revision: 1,
            analysis_pending: false,

            ..Default::default()
        },
        0,
    );
    assert_eq!(view.params.pitch_edit[20], 61.0);
}

#[test]
fn journal_diff_is_one_shot_and_commit_advances_epoch() {
    let mut journal = GeometryJournal::default();
    let old = clip(0.0, 0.05, 0.0, 0.05, 1.0);
    journal.commit(&GeometryFrame::complete(vec![old.clone()]), 1);
    let new = clip(0.02, 0.05, 0.0, 0.05, 1.0);
    assert_eq!(
        journal
            .diff(&GeometryFrame::complete(vec![new.clone()]))
            .len(),
        1
    );
    journal.commit(&GeometryFrame::complete(vec![new.clone()]), 2);
    assert!(journal.diff(&GeometryFrame::complete(vec![new])).is_empty());
}

/// G1: an empty frame must not prune the log (the top cause of "lock stopped working").
#[test]
fn empty_frame_never_prunes_the_journal() {
    let mut journal = GeometryJournal::default();
    let old = clip(0.0, 0.05, 0.0, 0.05, 1.0);
    journal.commit(&GeometryFrame::complete(vec![old.clone()]), 1);
    assert!(journal.diff(&GeometryFrame::partial(Vec::new())).is_empty());
    assert_eq!(journal.entries().len(), 1, "partial empty frame pruned");
    assert!(journal
        .diff(&GeometryFrame::complete(Vec::new()))
        .is_empty());
    assert_eq!(journal.entries().len(), 1, "diff must not prune at all");
    journal.commit(&GeometryFrame::complete(Vec::new()), 2);
    assert!(
        journal.entries().is_empty(),
        "complete empty frame must prune"
    );
}

/// G2: an incomplete frame only adds/updates; never drop a live entry for "not enumerated".
#[test]
fn incomplete_frame_keeps_unseen_entries() {
    let mut journal = GeometryJournal::default();
    let a = clip(0.0, 0.05, 0.0, 0.05, 1.0);
    let b = ClipGeometry {
        key: GeometryKey::clip("b"),
        ..a.clone()
    };
    journal.commit(&GeometryFrame::complete(vec![a.clone(), b.clone()]), 1);
    journal.commit(&GeometryFrame::partial(vec![a.clone()]), 2);
    assert_eq!(journal.entries().len(), 2, "partial commit must merge");
    journal.commit(&GeometryFrame::complete(vec![a]), 3);
    assert_eq!(journal.entries().len(), 1, "complete commit must replace");
}

/// G4: identity changed, material did not => a Move (not a Copy).
#[test]
fn a_move_with_new_identity_becomes_a_move_not_a_copy() {
    let mut journal = GeometryJournal::default();
    let old = ClipGeometry {
        key: GeometryKey::region(7),
        ..clip(0.0, 0.05, 0.0, 0.05, 1.0)
    };
    journal.commit(&GeometryFrame::complete(vec![old.clone()]), 1);
    let new = ClipGeometry {
        key: GeometryKey::item("{GUID}"),
        ..clip(0.20, 0.05, 0.0, 0.05, 1.0)
    };
    let deltas = journal.diff(&GeometryFrame::complete(vec![new]));
    assert_eq!(deltas.len(), 1);
    assert!(matches!(deltas[0].op, GeometryOp::Move { .. }));
    let mut authority = authority_with_run();
    apply_geometry_transaction(&mut authority, &deltas).unwrap();
    // The old window is cleared and the new one attached; samples outside stay (other time).
    let runs = &authority.roots["root"].runs["pitch_edit"];
    assert!(
        runs.iter()
            .all(|run| run.placement.start_sec >= 0.05 - 1e-9),
        "no sample may stay inside the old window: {runs:?}"
    );
    assert!(
        runs.iter()
            .any(|run| (run.placement.start_sec - 0.20).abs() < 1e-9),
        "the moved segment must land on the new position"
    );
}

/// Identity changed and source window same but length changed => not a Move: pairing on the
/// source window alone would translate the curve without scaling (worse than not moving).
#[test]
fn a_length_change_with_a_new_identity_is_not_a_move() {
    let mut journal = GeometryJournal::default();
    let old = ClipGeometry {
        key: GeometryKey::item("{OLD}"),
        ..clip(0.0, 0.10, 0.0, 0.10, 1.0)
    };
    journal.commit(&GeometryFrame::complete(vec![old]), 1);
    let fresh = ClipGeometry {
        key: GeometryKey::item("{NEW}"),
        ..clip(0.05, 0.05, 0.0, 0.10, 1.0)
    };
    assert!(
        journal
            .diff(&GeometryFrame::complete(vec![fresh]))
            .is_empty(),
        "长度变了就不是同一条 clip 换了身份"
    );
}

/// G5: identity upgrade only (position unchanged) => no delta.
#[test]
fn an_identity_upgrade_produces_no_delta() {
    let mut journal = GeometryJournal::default();
    let old = ClipGeometry {
        key: GeometryKey::region(7),
        ..clip(0.0, 0.05, 0.0, 0.05, 1.0)
    };
    journal.commit(&GeometryFrame::complete(vec![old]), 1);
    let new = ClipGeometry {
        key: GeometryKey::item("{GUID}"),
        ..clip(0.0, 0.05, 0.0, 0.05, 1.0)
    };
    assert!(journal
        .diff(&GeometryFrame::complete(vec![new.clone()]))
        .is_empty());
    journal.commit(&GeometryFrame::complete(vec![new]), 2);
    assert_eq!(journal.entries().len(), 1);
}

/// G6: a real copy (source still present) => Copy; the source curve is byte-identical.
#[test]
fn a_duplicate_keeps_the_source_curve() {
    let mut journal = GeometryJournal::default();
    let source = clip(0.0, 0.05, 0.0, 0.05, 1.0);
    journal.commit(&GeometryFrame::complete(vec![source.clone()]), 1);
    let copy = ClipGeometry {
        key: GeometryKey::item("{COPY}"),
        ..clip(0.20, 0.05, 0.0, 0.05, 1.0)
    };
    let deltas = journal.diff(&GeometryFrame::complete(vec![source, copy]));
    assert_eq!(deltas.len(), 1);
    assert!(matches!(deltas[0].op, GeometryOp::Copy { .. }));
}

/// G7: several same-content entries appearing together => do not guess.
#[test]
fn ambiguous_pairs_are_not_guessed() {
    let mut journal = GeometryJournal::default();
    let a = clip(0.0, 0.05, 0.0, 0.05, 1.0);
    let b = ClipGeometry {
        key: GeometryKey::clip("b"),
        ..clip(0.10, 0.05, 0.0, 0.05, 1.0)
    };
    journal.commit(&GeometryFrame::complete(vec![a, b]), 1);
    let a2 = ClipGeometry {
        key: GeometryKey::item("{A}"),
        ..clip(0.30, 0.05, 0.0, 0.05, 1.0)
    };
    let b2 = ClipGeometry {
        key: GeometryKey::item("{B}"),
        ..clip(0.40, 0.05, 0.0, 0.05, 1.0)
    };
    let deltas = journal.diff(&GeometryFrame::complete(vec![a2, b2]));
    assert!(
        deltas.is_empty(),
        "two same-content pairs must not be guessed: {deltas:?}"
    );
}

/// After a stretch every frame inside the clip range must still be an edited value. Runs store
/// cells, and the old "last sample instant" coverage let one frame fall back to the baseline
/// (see `param_authority.md`); judged frame by frame, as the user sees it.
#[test]
fn a_stretch_keeps_the_last_cell_of_every_curve() {
    const DRAWN: f32 = 0.6;
    let mut authority = ParamAuthority::default();
    // Clip [0, 0.2): 40 cells x 5 ms, both curves fully drawn.
    authority
        .write_range("root", "pitch", 0, &[61.0; 40], &[true; 40], 0.0)
        .unwrap();
    authority
        .write_range("root", "dyn", 0, &[DRAWN; 40], &[true; 40], -1.0)
        .unwrap();
    let old = clip(0.0, 0.2, 0.0, 0.2, 1.0);
    let new = clip(0.0, 0.4, 0.0, 0.2, 0.5);
    apply_geometry_transaction(&mut authority, &[delta(&old, &new)]).unwrap();
    let view = compose_root_view("root", &authority, &baseline(200), 0);
    // After the stretch the clip covers 80 cells (0 ... 0.395 s).
    assert!(
        view.params.pitch_edit.len() >= 80,
        "视图至少要覆盖拉伸后的整条剪辑：{} 帧",
        view.params.pitch_edit.len()
    );
    let pitch_lost: Vec<usize> = (0..80)
        .filter(|&i| (view.params.pitch_edit[i] - 61.0).abs() > 1e-4)
        .collect();
    assert!(
        pitch_lost.is_empty(),
        "拉伸后这些帧回到了原始值: {pitch_lost:?}"
    );
    let dyn_lost: Vec<usize> = (0..80)
        .filter(|&i| (view.params.extra_curves["dyn"][i] - DRAWN).abs() > 1e-4)
        .collect();
    assert!(
        dyn_lost.is_empty(),
        "动态参数线拉伸后这些帧回到了未画状态: {dyn_lost:?}"
    );
}

/// A move carries only the cells the window covers; the cell at the window end belongs to the
/// next material (`contains_old` was once closed and took it along). Judged by moved cells ==
/// window cells, with the neighbor's first frame confirmed in place.
#[test]
fn a_move_keeps_the_cell_after_the_window_where_it_belongs() {
    let mut authority = ParamAuthority::default();
    authority.frame_period_ms = 10.0;
    authority
        .write_range("root", "pitch", 0, &[61.0; 30], &[true; 30], 0.0)
        .unwrap();
    let old = clip(0.1, 0.1, 0.1, 0.1, 1.0);
    let new = clip(0.4, 0.1, 0.1, 0.1, 1.0);
    apply_geometry_transaction(&mut authority, &[delta(&old, &new)]).unwrap();
    let runs = &authority.roots["root"].runs["pitch_edit"];
    let moved = runs
        .iter()
        .find(|run| (run.placement.start_sec - 0.4).abs() < 1e-9)
        .expect("被拖动的窗口必须搬到新位置");
    assert_eq!(moved.values.len(), 10, "[0.10, 0.20) 共 10 格");
    let view = compose_root_view("root", &authority, &baseline(40), 0);
    assert!(
        (view.params.pitch_edit[20] - 61.0).abs() < 1e-4,
        "0.20 s 那一格是下一段素材的第一格，必须留在原位"
    );
}

/// G9: applied_deltas must count Copy too.
#[test]
fn geometry_transaction_reports_every_delta() {
    let mut authority = authority_with_run();
    let source = clip(0.0, 0.03, 0.0, 0.03, 1.0);
    let copy = ClipGeometry {
        key: GeometryKey::clip("copy"),
        ..clip(0.10, 0.03, 0.0, 0.03, 1.0)
    };
    let delta = GeometryDelta {
        key: copy.key.clone(),
        old_root: "root".into(),
        new_root: "root".into(),
        old: GeometryWindow::new(0.0, 0.03),
        new: GeometryWindow::new(0.10, 0.03),
        op: GeometryOp::Copy {
            source: GeometryWindow::new(0.0, 0.03),
            target: GeometryWindow::new(0.10, 0.03),
        },
        priority: 0,
        order: 0,
    };
    let report = apply_geometry_transaction(&mut authority, &[delta]).unwrap();
    assert_eq!(report.applied_deltas, 1);
    let _ = source;
}
