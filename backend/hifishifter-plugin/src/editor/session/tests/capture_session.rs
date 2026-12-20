use super::*;
use hifishifter_plugin_core::sync;

/// **从未绑定过 ARA 的实例必须能拿到编辑器会话 —— 哪怕形态还没落定。**
///
/// 【为什么这条是那个 bug 的回归】形态要等 `setActive` 之后 `ARA_BINDING_GRACE`
/// （5 秒）才落定，而**窗口打开的那一刻必然早于它**。此前 `editor_session()` 要求
/// `mode() == Capture`，于是探活拿到 `ARA_NOT_BOUND`（终态）⇒ 整页替换成
/// "插件会话不可用"，且不可恢复 —— 非 ARA 宿主永远打不开界面。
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

/// **Capture 形态的宿主时钟来自 owner，不是文档。**
///
/// 【为什么这是回归测试】`transport()` / `playback_state()` 此前只读**文档**时钟，
/// 而 Capture 形态没有文档 —— 于是两者恒定返回 `(0, false)`：插件 UI 的播放光标
/// 钉在 0，且永远认为宿主没在播放。而宿主位置其实一直在写（`observe_transport` 在
/// **每个音频块**上写 owner 的时钟），只是没有任何一条命令去读它。
#[test]
fn a_capture_session_reads_the_host_clock_instead_of_a_document() {
    let owner = Arc::new(ExtensionOwner::default());
    owner.set_setup_sample_rate(48_000.0);
    owner.note_binding_window_closed_without_ara();
    // 时钟的装载点与 `setupProcessing` 里调的是同一个函数。
    owner.arm_capture_rendering();
    let session = owner.capture_session().unwrap();
    assert!(session.is_capture());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_eq!(session.transport(), (0.0, false), "还没收到宿主上下文");
        // 时钟**已经装载**（`setupProcessing` 会做这件事），只是还没收到任何上下文：
        // 位置是 0、没在播放，而"位置来自宿主"这件事为真 —— 与 ARA 形态同一口径
        // （那里也恒为真）。前端据此知道那个 0 是"宿主在 0"而不是"读不到"。
        assert_eq!(session.playback_state()["host_authoritative"], true);
        // 宿主在播放，位置 1.5 s。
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
        // 宿主停止 ⇒ 如实回落（面板据此说"宿主没在播放，录不到内容"）。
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

/// **Capture 形态没有 ARA 文档，但界面必须能用。**
///
/// 【为什么这条必须有】`EditorSession` 此前只能从 `DocumentSession` 创建，于是非 ARA
/// 宿主里每一条会话级命令都返回 `ARA_NOT_BOUND` —— 界面整页报"会话不可用"，用户既录
/// 不了也改不了音高。这条钉住四件事：会话存在、时间线来自捕获存储、用户曲线在重投影
/// 之后仍然在、渲染用的时间线回到源 id 域。
#[test]
fn a_capture_session_edits_without_any_ara_document() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().expect("Capture 形态必须有会话");
    // 【为什么要包 catch_unwind】断言失败会 unwind，而会话的 worker 线程只在
    // `close()` 里 join —— 不兜住就会留下一个活着的线程与进程，整套测试挂住。
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        capture_session_body(&session);
    }));
    session.close();
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

/// Capture 的渲染输入：带**用户曲线**的时间线 + 捕获存储的 PCM，且与导出共用。
///
/// 【为什么这条必须存在】播放（`capture_prepare_job`）与导出
/// （`export_audio_to_file`）都取这一份。若其中一条退回"只有几何的捕获存储时间线"，
/// 用户就会听到处理后的声音、导出未处理的（或反过来）—— 而那是最难排查的一类不一致。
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
    // 【为什么比的是"发布代次"】它是渲染版本闸的据：任何改了时间线并发布的路径
    // 都会推进它，包括不标脏的那些（见 `timeline_revision` 的字段说明）。
    assert_eq!(edit, session.timeline_revision());
    let timeline = input.timeline.as_ref().unwrap();
    assert_eq!(timeline.clips.len(), 1);
    assert!(
        timeline.clips[0]
            .source_path
            .as_deref()
            .unwrap()
            .starts_with("capture://"),
        "渲染时间线必须在源 id 域（`RenderInput.sources` 按 id 索引）"
    );
    assert!(!input.sources.is_empty(), "素材必须随输入一起给出");
    assert!(!input.regions.is_empty(), "区域必须由同一条时间线派生");
    // 用户改一次参数 ⇒ 编辑代次前进 ⇒ 渲染版本变化。不变的话"改了音高却不重算"
    // 就是一个静默的失效：界面变了，声音还是旧的。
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
        let path = timeline.clips[0].source_path.clone().unwrap();
        assert!(
            std::path::Path::new(&path).exists(),
            "界面上的源必须是本会话物化出来的私有副本：{path}"
        );
        (
            timeline.params_by_root_track.keys().next().unwrap().clone(),
            path,
        )
    };

    // 用户改曲线 ⇒ 重新投影不能把它清掉。
    //
    // 【为什么必须置 `pitch_edit_user_modified`】内核的既有规则是"未显式编辑过的
    // 曲线在源变化时清空（它是从旧原线推导出来的），显式编辑过的保留"。真实的参数
    // 写入会置这一位（`ParamHost` 的写入路径），测试要按同一形状喂。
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
        // 【为什么不断言长度】`ensure_params_for_root` 会把曲线规整到"当前工程长度的
        // 目标帧数"（这里比 8 长），那是它的既定职责。要看的是**用户写下的那几个值
        // 还在不在** —— 丢了就等于"改完音高又白改"，而且界面上看不出来。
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

    // 渲染要的是源 id 域（`RenderInput.sources` 按 id 索引），不是私有副本路径。
    let render = session.render_timeline().unwrap();
    let id = render.clips[0].source_path.clone().unwrap();
    assert!(
        id.starts_with("capture://"),
        "渲染时间线的源引用必须是源 id：{id}"
    );
    assert_ne!(id, path);

    // 没有文档时播放读数、传输读数、发布都仍然可用（界面每 250ms 问一次）。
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

    // 命令分发走的是同一条会话（前端启动扇出全是它）。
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
