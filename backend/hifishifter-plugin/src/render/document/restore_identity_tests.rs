use super::*;
use hifishifter_plugin_core::sync;

/// Two top-level tracks with fixed geometry: this module only cares which roots are recomposed and
/// who replaces the authority.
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
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(host.clone());
    document
}

/// A **real** user curve. An empty root cannot serve as a fixture: the merge ends with
/// `authority.sanitize()` whose last step is `roots.retain(!is_empty)`, which would disguise "this
/// root was replaced" as "it never existed".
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

/// A component-state payload **responsible for root-a only** (component state is trimmed per
/// instance).
fn payload_for_a() -> crate::state_channel::EditState {
    let mut payload = crate::state_channel::EditState::default();
    payload.authority = curve_authority(&["root-a"]);
    payload
}

/// The scope of component state is **declared by the caller**: `bindings` is "which tracks this
/// payload is responsible for".
fn scope_a() -> crate::state_channel::TrackBindings {
    let mut bindings = crate::state_channel::TrackBindings::new();
    bindings.insert("root-a".into(), vec![("mod-a".into(), "src-a".into())]);
    bindings
}

/// Invariant: the watermark counts only while the authority has not moved. `payload_already_merged`
/// is the sole credential for skipping a merge; too loose (no watermark) swallows the user's edit
/// when the host hands back the same old payload, too tight (watermark without digest) disables
/// dedup and 52 instances merge once each.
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
    // After the authority moves once (a user stroke, or another instance merged other roots) the
    // watermark mismatches.
    document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .revision += 1;
    assert!(
        !document.payload_already_merged(digest),
        "权威动过之后，同一份载荷不再是\"已经在位\" —— 再合一次是重复劳动，跳过它也不丢东西"
    );
    document.close();
}

/// Regression: a layout-only change is a new baseline and `revision` must advance. The frontend
/// validates the original line by `baseline_revision` / `geometry_signature`; with identical arrays
/// and a new layout key a non-advancing `revision` would tell it the old line is still right (after
/// stretching an item the dashed line would keep its old length and shape).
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
    // Only the layout key changes: the curve arrays are byte-identical.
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
    // Nothing really changed: no change, no advance.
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

/// Regression: a merge recomposes only the roots in the payload's scope (recomposition is an
/// O(project frames) allocation; the old per-instance full pass produced 52 wasted arrays behind
/// the 93 `[param] host replay` lines).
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

/// Regression: a real undo still replaces the in-scope authority wholesale. Dedup may only skip
/// repeated work, never swallow an undo: when undoing to "no stroke on this root" the root is
/// **absent** in the payload and the overwrite must delete it. Roots outside the scope must
/// not move (else the second instance's payload erases the first one's curves).
#[test]
fn a_genuine_undo_still_overwrites_the_authority() {
    let host = host_with_two_roots();
    let document = document_with(&host);
    {
        let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        edits.authority = curve_authority(&["root-a", "root-b"]);
        edits.revision = 7;
    }
    // Undo target: no stroke on root-a (the scope is still declared by bindings).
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
        .lock_or_recover_ranked(sync::LockRank::Edits)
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
