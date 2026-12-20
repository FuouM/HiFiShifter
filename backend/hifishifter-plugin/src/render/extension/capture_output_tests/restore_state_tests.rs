use super::*;
use hifishifter_plugin_core::sync;

/// 在会话时间线上写一条用户曲线（Capture 形态下"处理"的全部内容）。
fn seed_capture_curve(owner: &Arc<ExtensionOwner>) -> Arc<crate::editor::session::EditorSession> {
    let session = owner.capture_session().expect("capture session");
    {
        let mut timeline = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        timeline.tracks.clear();
        timeline.tracks.push(hifishifter_kernel::state::Track {
            id: "capture-track".into(),
            name: "Capture".into(),
            parent_id: None,
            order: 0,
            muted: false,
            solo: false,
            volume: 1.0,
            compose_enabled: true,
            pitch_analysis_algo: Default::default(),
            color: String::new(),
        });
        let mut params = hifishifter_kernel::state::TrackParamsState::default();
        params.pitch_edit = vec![61.0, 63.0];
        params.pitch_edit_user_modified = true;
        timeline
            .params_by_root_track
            .insert("capture-track".into(), params);
    }
    session
}

/// **非 ARA 的曲线必须进组件 state。**
///
/// 【为什么这是本轮最重要的回归之一】用户报"保存工程后重开，参数全丢"。根因是
/// `encode_state` 在没有 ARA 文档时序列化 `self.edits` —— 一个从未被 Capture
/// 路径写过的默认字段。这条钉住真正的权威（会话时间线）确实被存了进去。
#[test]
fn capture_curves_are_saved_with_the_component_state() {
    let owner = insert_owner();
    record(&owner, 256);
    let session = seed_capture_curve(&owner);

    let bytes = owner.encode_state().expect("save succeeds");
    let state = hifishifter_plugin_core::component_state::ComponentState::decode(&bytes).unwrap();
    let edits = crate::editor::capture_edits::CaptureEdits::decode(
        state
            .capture_edits
            .as_deref()
            .expect("Capture 编辑必须随组件 state 保存"),
    )
    .unwrap();
    assert_eq!(
        edits.params_by_root_track["capture-track"].pitch_edit,
        vec![61.0, 63.0]
    );
    assert!(edits.params_by_root_track["capture-track"].pitch_edit_user_modified);
    session.close();
}

/// **恢复时没有会话也不能丢**：字节块先暂存在 owner 上，创建会话时补投。
///
/// 【为什么必须有这一条】`setState` 到达时用户往往从没开过编辑器窗口 —— 那一刻没有
/// 会话可投递。若那条路直接返回，恢复就静默丢失（与修复前的症状完全一样）。
#[test]
fn a_saved_capture_curve_reaches_the_session_created_after_restore() {
    let source = insert_owner();
    record(&source, 256);
    let session = seed_capture_curve(&source);
    let bytes = source.encode_state().expect("save succeeds");
    session.close();

    let target = insert_owner();
    assert!(
        target.capture_session_if_initialized().is_none(),
        "前提：目标实例还没有会话"
    );
    target.restore_state(&bytes).expect("restore succeeds");
    let restored = target
        .capture_session()
        .expect("session is created on demand");
    assert_eq!(
        restored.staged_capture_edit_roots(),
        vec!["capture-track".to_string()],
        "恢复的曲线必须在会话创建时补投"
    );
    restored.close();
}

/// **没开过窗口时保存不能失败。**
///
/// 【为什么必须钉住】`encode_state` 会把 `Err` 变成 `K_RESULT_FALSE`，宿主据此提示
/// "插件存档失败"。用户没开窗口只是"没有曲线"，不是错误。
#[test]
fn saving_without_an_open_editor_succeeds_and_has_no_capture_edits() {
    let owner = insert_owner();
    record(&owner, 256);
    let bytes = owner
        .encode_state()
        .expect("save succeeds without a session");
    let state = hifishifter_plugin_core::component_state::ComponentState::decode(&bytes).unwrap();
    assert!(
        state.capture_edits.is_none(),
        "没有会话 ⇒ 没有用户曲线可存，但清单仍然要在"
    );
    assert!(state.capture.is_some(), "take 清单必须仍然随存档走");
}
