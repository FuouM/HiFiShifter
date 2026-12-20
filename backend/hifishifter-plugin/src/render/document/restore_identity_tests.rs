use super::*;

/// 两条顶层轨，几何固定：本模块只关心"哪几根被重合成"与"权威被谁替换"。
fn host_with_two_roots() -> hifishifter_kernel::state::TimelineState {
    serde_json::from_value(serde_json::json!({
        "tracks": [
            {"id": "root-a", "name": "a", "order": 0},
            {"id": "root-b", "name": "b", "order": 1},
        ],
        "clips": [],
        "bpm": 120.0,
        "project_sec": 1.0,
    }))
    .unwrap()
}

fn document_with(
    host: &hifishifter_kernel::state::TimelineState,
) -> std::sync::Arc<DocumentSession> {
    let document = DocumentSession::new(50_101);
    *document
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(host.clone());
    document
}

/// 一条**真实的**用户曲线。
///
/// 【为什么不能插一个空根】合入末尾会 `authority.sanitize()`，而它最后一步就是
/// `roots.retain(!is_empty)`：空根会被剪掉，用它当夹具会把"这根被替换过"伪装成
/// "这根本来就没有"。
fn curve_authority(roots: &[&str]) -> hifishifter_kernel::editor::param_authority::ParamAuthority {
    let mut authority = hifishifter_kernel::editor::param_authority::ParamAuthority::default();
    authority.frame_period_ms = 10.0;
    for root in roots {
        authority
            .write_range(root, "pitch", 0, &[2.0, 3.0], &[true, true], 0.0)
            .expect("write");
    }
    authority
}

/// 一份**只负责 root-a** 的组件状态载荷 —— 组件状态本来就是按实例裁剪的。
fn payload_for_a() -> crate::state_channel::EditState {
    let mut payload = crate::state_channel::EditState::default();
    payload.authority = curve_authority(&["root-a"]);
    payload
}

/// 组件状态的作用域由**调用方声明**：`bindings` 就是"这份载荷负责哪些轨"。
fn scope_a() -> crate::state_channel::TrackBindings {
    let mut bindings = crate::state_channel::TrackBindings::new();
    bindings.insert("root-a".into(), vec![("mod-a".into(), "src-a".into())]);
    bindings
}

/// **不变量：水位只在"权威没动过"时才算数。**
///
/// 【为什么需要这条】`payload_already_merged` 是"跳过合入"的唯一凭据。它错在
/// 放宽（不查水位）⇒ 用户画完线、宿主再交回同一份旧载荷时，那笔编辑被吞掉；
/// 它错在收紧（只查水位不查摘要）⇒ 去重整个失效，52 个实例各合一次。
#[test]
fn the_document_remembers_the_payload_it_just_merged() {
    let host = host_with_two_roots();
    let document = document_with(&host);
    let digest = payload_for_a().user_data_digest().expect("digest");
    assert!(
        !document.payload_already_merged(digest),
        "还没合入过任何载荷，不得声称\"已经在位\""
    );
    document.note_payload_merged(digest);
    assert!(
        document.payload_already_merged(digest),
        "刚合入的载荷就是已经在位"
    );
    // 权威动一次（用户画了一笔，或另一个实例合入了别的根）之后水位失配。
    document
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .revision += 1;
    assert!(
        !document.payload_already_merged(digest),
        "权威动过之后，同一份载荷不再是\"已经在位\" —— 再合一次是重复劳动，跳过它也不丢东西"
    );
    document.close();
}

/// **回归：只改布局也算一次新基线，`revision` 必须前进。**
///
/// 【为什么这条是症状一的读数层】前端拿 `baseline_revision` / `geometry_signature`
/// 校验"我画的这条原线是不是当前布局的那一份"。数组逐字节相同、只有布局键变了
/// 时，`revision` 不前进就等于告诉前端"你手上那份还是对的" —— 而它描述的是旧
/// 布局：拉伸一个 item 之后，虚线仍是旧长度、旧形状。
#[test]
fn the_baseline_revision_advances_on_a_layout_only_change() {
    use hifishifter_kernel::editor::param_authority::RootBaseline;
    let document = DocumentSession::new(50_301);
    let mut baseline = RootBaseline {
        frame_period_ms: 10.0,
        layout_key: Some("layout-a".into()),
        content_key: Some("content".into()),
        pitch_orig: vec![60.0, 62.0, 64.0],
        ready: true,
        ..Default::default()
    };
    assert!(
        document.publish_baseline("root-a", baseline.clone()),
        "第一次发布必然算一次变化"
    );
    let first = document
        .baseline
        .lock_or_recover()
        .get("root-a")
        .map(|base| base.revision)
        .expect("基线必须已经在表里");
    // 只换布局键：曲线数组逐字节相同。
    baseline.layout_key = Some("layout-b".into());
    assert!(
        document.publish_baseline("root-a", baseline.clone()),
        "只改布局也必须算一次新基线（数组相同不等于描述的对象相同）"
    );
    let second = document
        .baseline
        .lock_or_recover()
        .get("root-a")
        .map(|base| base.revision)
        .expect("基线必须还在表里");
    assert!(
        second > first,
        "布局变了 revision 必须前进：{first} → {second}"
    );
    // 真正什么都没变：不算变化，也不推进。
    assert!(!document.publish_baseline("root-a", baseline));
    assert_eq!(
        document
            .baseline
            .lock_or_recover()
            .get("root-a")
            .map(|base| base.revision),
        Some(second),
        "稳态下不得凭空产生新基线"
    );
    document.close();
}

/// **回归：合入只重合成载荷作用域内的根。**
///
/// 【为什么这条是必需的】重合成是 `O(工程帧数)` 的一次整长数组分配与填充
/// （一条 96 秒、10 ms 帧的轨约 9600 个 f32）。旧实现对**全部**顶层根各算一遍，
/// 而组件状态只覆盖其中几条：现场 52 个实例 × 每实例一次全量合入 = 52 份白算的
/// 数组，`[param] host replay` 93 行背后全是它。
#[test]
fn a_replay_does_not_recompose_out_of_scope_roots() {
    let host = host_with_two_roots();
    let document = document_with(&host);
    let bindings = scope_a();
    take_recomposed_roots();
    match document.merge_restore_locked(&payload_for_a(), &host, &bindings) {
        Ok(RestoreMerge::Merged) => {}
        Ok(RestoreMerge::Waiting(reason)) => panic!("合入被挂起：{reason}"),
        Err(error) => panic!("合入失败：{error}"),
    }
    assert_eq!(
        take_recomposed_roots(),
        vec!["root-a".to_owned()],
        "只该重合成载荷负责的那一根；作用域外的根重合成出来是逐字节相同的数组"
    );
    document.close();
}

/// **回归：真正的撤销仍然整份替换作用域内的权威。**
///
/// 去重的代价只能是"跳过重复劳动"，不能是"吞掉一次撤销"。撤销到"这一根上一笔
/// 都没有"时，载荷里那条根**不存在** —— 覆盖语义必须把它删掉，而不是留着。
/// 同时作用域外的根一个都不许动：否则第二个实例的载荷会把第一个实例的曲线抹掉
/// （现场表现为"粘贴之后只有最后一个实例的曲线还在"）。
#[test]
fn a_genuine_undo_still_overwrites_the_authority() {
    let host = host_with_two_roots();
    let document = document_with(&host);
    {
        let mut edits = document
            .edits
            .lock_or_recover_ranked(crate::sync::LockRank::Edits);
        edits.authority = curve_authority(&["root-a", "root-b"]);
        edits.revision = 7;
    }
    // 撤销目标：root-a 上一笔都没有（作用域仍由 bindings 声明）。
    let mut undo_target = crate::state_channel::EditState::default();
    undo_target.from_archive = true;
    undo_target.arrived_in_host_replay = true;
    undo_target.revision = 6;
    let bindings = scope_a();
    match document.merge_restore_locked(&undo_target, &host, &bindings) {
        Ok(RestoreMerge::Merged) => {}
        Ok(RestoreMerge::Waiting(reason)) => panic!("合入被挂起：{reason}"),
        Err(error) => panic!("合入失败：{error}"),
    }
    let roots = document
        .edits
        .lock_or_recover_ranked(crate::sync::LockRank::Edits)
        .authority
        .roots
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    assert!(
        !roots.contains(&"root-a".to_owned()),
        "撤销必须把作用域内的根删掉：{roots:?}"
    );
    assert!(
        roots.contains(&"root-b".to_owned()),
        "作用域外的根一个都不许动：{roots:?}"
    );
    document.close();
}
