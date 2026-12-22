use super::*;
use hifishifter_plugin_core::sync;

/// **An instance never bound to ARA must still get an editor session, even before the form
/// settles.** The form only settles `ARA_BINDING_GRACE` (5 s) after `setActive`, while the
/// window opens earlier; requiring `mode() == Capture` gave the terminal `ARA_NOT_BOUND` and
/// replaced the page with "plugin session unavailable", unrecoverable on non-ARA hosts.
#[test]
fn an_instance_that_never_bound_ara_is_served_by_the_capture_session() {
    let owner = Arc::new(ExtensionOwner::default());
    assert_eq!(
        owner.mode(),
        crate::render::extension::InstanceMode::Undetermined,
        "没有 setActive 也没有绑定 ⇒ 形态未定（这正是窗口刚打开时的样子）"
    );
    let first = owner
        .editor_session()
        .expect("未绑定的实例必须有可用的编辑器会话");
    assert!(first.is_capture());
    assert!(
        Arc::ptr_eq(&first, &owner.editor_session().unwrap()),
        "同一实例必须是同一份会话"
    );
    first.close();
}

/// **The Capture host clock comes from the owner, not the document.** `transport()` /
/// `playback_state()` used to read only the document clock and returned `(0, false)` forever,
/// although `observe_transport` writes the owner's clock on every audio block.
#[test]
fn a_capture_session_reads_the_host_clock_instead_of_a_document() {
    let owner = Arc::new(ExtensionOwner::default());
    owner.set_setup_sample_rate(48_000.0);
    owner.note_binding_window_closed_without_ara();
    // The clock is loaded by the same function `setupProcessing` calls.
    owner.arm_capture_rendering();
    let session = owner.capture_session().unwrap();
    assert!(session.is_capture());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_eq!(session.transport(), (0.0, false), "还没收到宿主上下文");
        // Clock loaded but no context yet: position 0, not playing, "position from host" true
        // (same as ARA), so the frontend knows 0 is "host at 0" and not "unreadable".
        assert_eq!(session.playback_state()["host_authoritative"], true);
        // Host playing at 1.5 s.
        owner.observe_transport(
            &crate::block_context::BlockContext {
                playing: true,
                tempo: Some(120.0),
                sample_rate: 48_000.0,
                project_time_samples: 72_000,
                ..Default::default()
            },
            0,
            512,
            true,
            0,
        );
        let (position, playing) = session.transport();
        assert!(playing, "宿主在播放必须如实报出");
        assert!(
            (position - 1.5).abs() < 1e-9,
            "位置必须来自宿主时钟，实际 {position}"
        );
        let state = session.playback_state();
        assert_eq!(state["is_playing"], true);
        assert_eq!(state["host_authoritative"], true);
        assert!((state["position_sec"].as_f64().unwrap() - 1.5).abs() < 1e-9);
        // Host stops: fall back honestly (the panel says "host not playing, nothing to record").
        owner.observe_transport(
            &crate::block_context::BlockContext {
                sample_rate: 48_000.0,
                project_time_samples: 72_000,
                ..Default::default()
            },
            0,
            512,
            true,
            0,
        );
        assert!(!session.transport().1, "停止播放必须如实回落");
    }));
    session.close();
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

/// **Capture has no ARA document, but the UI must work.** Pins four things: the session
/// exists, the timeline comes from the capture store, user curves survive re-projection, and
/// the render timeline is back in the source-id domain.
#[test]
fn a_capture_session_edits_without_any_ara_document() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().expect("Capture 形态必须有会话");
    // catch_unwind: a failed assertion unwinds while the worker is only joined in `close()`;
    // without it a live thread would hang the whole test run.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        capture_session_body(&session);
    }));
    session.close();
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

/// Capture render input: the timeline carrying **user curves** + the capture store PCM, shared
/// with export; if playback and export disagreed the user would hear processed audio and
/// export unprocessed (or vice versa).
#[test]
fn capture_render_input_carries_the_user_curves_for_both_playback_and_export() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().unwrap();
    session.ensure_loaded(true).unwrap();
    let (take, edit, with_curves, input) = owner.capture_render_input(true).unwrap().unwrap();
    assert!(take > 0, "渲染输入必须绑定到活动 take");
    assert!(
        with_curves,
        "会话已加载 ⇒ 这份时间线必须带着用户曲线（否则画完线不会生效）"
    );
    // Compare the publish generation: it is the render version gate (see `timeline_revision`).
    assert_eq!(edit, session.timeline_revision());
    let timeline = input.timeline.as_ref().unwrap();
    assert_eq!(timeline.clips.len(), 1);
    assert!(
        timeline.clips[0]
            .source_path()
            .as_deref()
            .unwrap()
            .starts_with("capture://"),
        "渲染时间线必须在源 id 域（`RenderInput.sources` 按 id 索引）"
    );
    assert!(!input.sources.is_empty(), "素材必须随输入一起给出");
    assert!(!input.regions.is_empty(), "区域必须由同一条时间线派生");
    // A parameter edit advances the edit generation and the render version, or "edited pitch,
    // no recompute" is a silent failure.
    let before = edit;
    session.mark_dirty();
    assert_ne!(
        owner.capture_render_input(true).unwrap().unwrap().1,
        before,
        "参数写入必须推进渲染版本"
    );
    session.close();
}

fn capture_session_body(session: &Arc<EditorSession>) {
    session.ensure_loaded(true).unwrap();

    let (root, path) = {
        let timeline = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        assert_eq!(timeline.tracks.len(), 1, "Capture 只有一条自建轨道");
        assert_eq!(timeline.clips.len(), 1, "录进来的音频必须出现在时间线上");
        assert_eq!(
            timeline.params_by_root_track.len(),
            1,
            "根轨道必须有参数状态，否则音高编辑器没有可改的东西"
        );
        let path = timeline.clips[0].source_path().clone().unwrap();
        assert!(
            std::path::Path::new(&path).exists(),
            "界面上的源必须是本会话物化出来的私有副本：{path}"
        );
        (
            timeline.params_by_root_track.keys().next().unwrap().clone(),
            path,
        )
    };

    // A user curve edit must survive re-projection. Set `pitch_edit_user_modified`: the kernel
    // clears curves never explicitly edited when the source changes, and real parameter writes
    // set this bit (`ParamHost` write path).
    {
        let mut timeline = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        params.pitch_edit = vec![62.0; 8];
        params.pitch_edit_user_modified = true;
    }
    session.ensure_loaded(true).unwrap();
    {
        let timeline = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let params = timeline.params_by_root_track.get(&root).unwrap();
        // Do not assert the length: `ensure_params_for_root` normalizes to the project frame
        // count; what matters is that the values the user wrote are still there.
        assert!(
            params.pitch_edit[..8].iter().all(|value| *value == 62.0),
            "重投影清掉用户曲线（前 8 个值应仍是 62.0）：{:?}",
            &params.pitch_edit[..8]
        );
        assert!(
            params.pitch_edit_user_modified,
            "用户显式编辑过这一位必须保留，否则下一次源变化会把曲线清掉"
        );
    }

    // Render wants the source-id domain (`RenderInput.sources` is indexed by id), not the
    // private copy path.
    let render = session.render_timeline().unwrap();
    let id = render.clips[0].source_path().clone().unwrap();
    assert!(
        id.starts_with("capture://"),
        "渲染时间线的源引用必须是源 id：{id}"
    );
    assert_ne!(id, path);

    // Without a document the playback / transport readings and publishing still work.
    assert_eq!(session.playback_state()["ok"], true);
    assert!(!session.transport().1, "Capture 没有宿主播放控制");
    let current = session
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clone();
    session.publish_timeline(current);
    assert!(
        session.error.lock_or_recover().is_none(),
        "Capture 的发布不得因为没有文档而失败：{:?}",
        session.error.lock_or_recover()
    );

    // Command dispatch uses the same session (the frontend startup fan-out).
    let payload =
        crate::editor::commands::dispatch(session, "get_timeline_state", serde_json::json!({}))
            .expect("Capture 形态下时间线命令必须可用");
    assert!(
        payload["clips"]
            .as_array()
            .is_some_and(|clips| clips.len() == 1),
        "时间线载荷必须带着录进来的那条片段：{payload}"
    );
}
