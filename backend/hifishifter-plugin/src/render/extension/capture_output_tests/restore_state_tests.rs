use super::*;
use hifishifter_plugin_core::sync;

/// Writes a user curve onto the session timeline (the content of "processing" in Capture mode).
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

/// Non-ARA curves must enter the component state (the session timeline is the real authority).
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

/// A restore without a session must not be lost: the bytes are stashed on the owner and delivered
/// when the session is created.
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

/// Saving must not fail when the window was never opened (`Err` becomes `K_RESULT_FALSE`, which
/// the host reports as a failed save; no window only means no curves).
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
