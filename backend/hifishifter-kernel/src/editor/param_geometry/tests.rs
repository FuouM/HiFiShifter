use super::*;
use crate::editor::param_authority::{compose_root_view, ParamAuthority, RootBaseline};

/// 一份"什么都没编辑"的基线（逐帧 60）。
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

/// 一条真实 `Clip`：走产品同一条反序列化 + 物化路径（默认值只有一个来源）。
fn clip_from(value: serde_json::Value) -> Clip {
    let mut clip: Clip = serde_json::from_value(value).unwrap();
    clip.normalize_takes();
    clip
}

/// 循环源 item：媒体 10 s，源窗口恒为 `[锚点, 媒体末)`（与 item 长度无关）。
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

/// **分割不是压缩。**
///
/// 【为什么这条必须存在】REAPER 新建 item 默认打开"循环源"（`B_LOOPSRC=1`），
/// 于是源窗口是 `[锚点, 媒体末)` —— 它**不随 item 长度收缩**。旧实现把倍率算成
/// `源窗口跨度 / 工程时长`，分割之后这个商从 1.0 变成 2.0，分类器据此判成一次
/// Stretch，把整条参数线压进左半段。用户报的就是这个："分割 item，参数线被压缩
/// 到该 item 范围内"。
///
/// 判据取"没有 delta"，因为那正是 `锁定参数线` 开启时唯一正确的处置：分割只改变
/// "这条 clip 露出素材的哪一段"，素材本身一个采样都没有被拉长压短。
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

/// 同一个 item 的**右边缘裁剪**同理：素材没被拉伸，曲线留在原地。
#[test]
fn a_loop_source_trim_is_not_a_stretch() {
    let parent = loop_item(10.0);
    let mut trimmed = parent.clone();
    trimmed.length_sec = 7.5;
    assert!(
        GeometryDelta::from_geometry(&geometry_of(&parent), &geometry_of(&trimmed), 0).is_none()
    );
}

/// 真正的拉伸（宿主改 `D_PLAYRATE` 并同步改长度）仍然必须缩放曲线。
///
/// 【为什么循环源也要测】倍率改口径之后，唯一的风险是"把真的拉伸也当成裁剪"。
/// 这条用例把那个方向钉死：1.0 倍 → 0.5 倍、10 s → 20 s，曲线间距必须翻倍。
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

/// 非循环 item 的分割同样什么都不搬（回归护栏：修循环源不能反过来放松这一条）。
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

/// **分割本身什么都不搬。**
///
/// 【为什么这条必须存在】用户报的"分割之后右半段的参数线被重置"，根因是插件侧
/// 把分割当成一次几何事件、并试图把父段的曲线"喂"给右半段。这条用例钉死的是
/// 相反的事实：分割之后宿主给出的是**两条新的 clip**（源窗各自是父段的一半），
/// 而参数 run 活在工程时间上 —— 它既没被删、也没被移动，**根本不需要任何处理**。
///
/// 判据取"分割前后 compose_root_view 逐帧相等"，因为那正是用户看见的东西。
#[test]
fn a_split_moves_nothing_and_needs_no_lineage() {
    let mut authority = authority_with_run();
    let before = compose_root_view("root", &authority, &baseline(20), 0);
    // 宿主把 [0.0, 0.2) 一刀切成 [0.0, 0.1) 与 [0.1, 0.2)：两条新 clip，源窗各半。
    // 它们与父段**没有**共同的内容窗口（各自只有一半），因此几何日志不会把它们
    // 配对成 Move —— 这里显式断言这一点。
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

/// 分割之后拖动**右半段**：只有右半段的线跟着走，左半段原地不动。
///
/// 【为什么这是锁关闭语义的完整表达】"线跟着素材走"只在用户真的搬动素材时发生；
/// 分割本身不搬。这条用例把两个动作分开验证：先分割（什么都不变），再移动右半段
/// （只有右半段那一段线被平移，且跨过分割点的那条 run 被切干净）。
#[test]
fn moving_one_half_after_a_split_leaves_the_other_half_in_place() {
    let mut authority = ParamAuthority::default();
    // 显式钉住帧周期：本用例的窗口算术全部以 10 ms 为单位。
    authority.frame_period_ms = 10.0;
    // 一条横跨分割点的 run：工程 [0.0, 0.3)，30 帧 × 10 ms。
    authority
        .write_range("root", "pitch", 0, &[61.0; 30], &[true; 30], 0.0)
        .unwrap();
    // 宿主在 0.1 s 处分割；右半段 [0.1, 0.2) 被拖到 [0.4, 0.5)。
    let old = clip(0.1, 0.1, 0.1, 0.1, 1.0);
    let new = clip(0.4, 0.1, 0.1, 0.1, 1.0);
    apply_geometry_transaction(&mut authority, &[delta(&old, &new)]).unwrap();

    let runs = &authority.roots["root"].runs["pitch_edit"];
    // 左半段（含分割点左侧）必须原地不动。
    let head = runs
        .iter()
        .find(|run| run.placement.start_sec.abs() < 1e-9)
        .expect("左半段必须留在原位");
    // 切点按**格**取：0.10 那一格属于被搬走的那一段，0.20 那一格不属于
    // （它是分割点右侧之后的第一格）。
    assert_eq!(head.values, vec![61.0; 10], "[0.00, 0.09] 共 10 格");
    // 右半段必须出现在新位置。
    let moved = runs
        .iter()
        .find(|run| (run.placement.start_sec - 0.4).abs() < 1e-9)
        .expect("右半段必须跟着素材走");
    // 被搬走的是窗口覆盖到的 10 格：[0.10, 0.20)。闭区间会把 0.20 那一格
    // 也带走 —— 那是下一段素材的第一格。
    assert_eq!(moved.values, vec![61.0; 10], "[0.10, 0.19] 共 10 格");
    // 旧位置不得留下残影。
    assert!(
        !runs
            .iter()
            .any(|run| (run.placement.start_sec - 0.1).abs() < 1e-9),
        "搬走的那一段不能在旧位置留残影"
    );
    // 分割点右侧 0.2 s 之后的部分（不在被拖动的窗口里）必须留在原位，
    // 且必须包含 0.20 那一格 —— 它是"下一段素材"的第一格，不能跟着走。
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

/// G1：空帧**不得**剪掉日志 —— 这是"锁定失效"的头号成因。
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

/// G2：不完整帧只允许新增/更新，绝不能因为"没枚举到"丢掉活着的条目。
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

/// G4：身份变了、素材没变 ⇒ 一次 **Move**（不是 Copy）。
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
    // 旧窗口被清空、新窗口接上；窗口之外的样本原地保留（那是另一段时间）。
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

/// 身份变了、源窗口一样、但**长度**变了 ⇒ 不是一次移动。
///
/// 【为什么不配对】宿主在"销毁并重建 region"的同时顺手裁短了这条 clip。若配对判据
/// 只看源窗口，它会被判成一次 Move —— 于是曲线被**整体平移却不缩放**：长度变了、
/// 曲线间距没变，比不动更糟。宁可这一帧不配对，等几何稳定后再算。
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

/// G5：只是身份升级（位置不变）⇒ 不产生 delta。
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

/// G6：真正的复制（源仍在）⇒ Copy，源曲线逐字节不变。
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

/// G7：同内容多条同时出现 ⇒ 不猜。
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

/// **拉伸之后，剪辑范围内的每一帧都必须还是编辑值。**
///
/// 【为什么这条必须存在】run 存的是**格**：第 i 个 value 拥有
/// `[start + i·spf, start + (i+1)·spf)`。旧实现把覆盖区间当成"末样本那一刻"，
/// 于是一次拉伸之后新时长比 `(n−1)·spf` 正好长出一格 —— 那一帧落回基线。
/// 用户报的就是这个："开了锁定参数线，拉伸一下，音高/动态参数线的边缘帧变回
/// 原始值"。判据取"逐帧仍等于编辑值"，因为那正是用户看见的东西。
#[test]
fn a_stretch_keeps_the_last_cell_of_every_curve() {
    const DRAWN: f32 = 0.6;
    let mut authority = ParamAuthority::default();
    // 剪辑 [0, 0.2)：40 格 × 5 ms，两条曲线都画满整条。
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
    // 拉伸后剪辑覆盖 80 格（0 … 0.395 s）。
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

/// 移动只搬**窗口覆盖到的格**：窗口终点那一格属于下一段素材。
///
/// 【为什么要单独钉】`contains_old` 曾经是闭区间，于是移动一条 clip 会把
/// 它右边紧邻的那一格也带走 —— 后一条 clip 的第一帧因此消失。判据取"被搬走的
/// 格数 == 窗口格数"，并用逐帧视图确认邻段首帧仍在原位。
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

/// G9：applied_deltas 必须把 Copy 也算进去。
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
