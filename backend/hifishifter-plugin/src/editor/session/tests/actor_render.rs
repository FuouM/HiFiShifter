use super::*;

/// 一段 pending 只在持续过久时报一次 —— 报完就不再重复，避免诊断变成刷屏。
#[test]
fn a_stuck_pending_period_is_reported_once() {
    let below = EditorSession::PENDING_REPORT_AFTER - std::time::Duration::from_millis(1);
    assert!(!EditorSession::pending_report_due(below, false));
    assert!(EditorSession::pending_report_due(
        EditorSession::PENDING_REPORT_AFTER,
        false
    ));
    assert!(
        !EditorSession::pending_report_due(std::time::Duration::from_secs(60), true),
        "同一段 pending 只报一次"
    );
}

/// **预算耗尽只是退避，不是永久停止自动渲染。**
///
/// 【为什么必须钉住】此前 `streak >= RENDER_RETRY_BUDGET` 即 `settled = true` ——
/// 自动渲染**再也不会**启动，直到用户下一次操作。而 8 次重试的间隔是 150 ms：
/// 它衡量的是"这 1.2 秒里宿主一直在变"，不是"这件事永远不会成功"。实测 Cubase 15
/// 上一次 `unsupported host position` 就是 8 次全失败后把界面**永久**冻结在旧版本
/// （日志 22:22:35 `gave up after 8 attempts`），而那个错误本身是瞬时的。
#[test]
fn exhausting_the_retry_budget_backs_off_instead_of_stopping() {
    for streak in 1..RENDER_RETRY_BUDGET {
        let RenderAction::Retry(delay) = render_retry_action(streak);
        assert_eq!(
            delay, RENDER_RETRY_INTERVAL,
            "预算内必须是快速重试（streak={streak}）"
        );
    }
    for streak in [RENDER_RETRY_BUDGET, RENDER_RETRY_BUDGET + 1, 1_000] {
        let RenderAction::Retry(delay) = render_retry_action(streak);
        assert_eq!(
            delay, RENDER_RETRY_BACKOFF,
            "预算耗尽必须退避而不是停止（streak={streak}）"
        );
    }
    assert!(
        RENDER_RETRY_BACKOFF > RENDER_RETRY_INTERVAL,
        "退避间隔必须真的更疏，否则这条改动等于没做"
    );
}

/// 参数专用Undo/Redo确实走actor历史，而不是宿主几何；同一分组中的多块曲线只撤一次。
#[test]
fn parameter_history_commands_restore_grouped_curve_and_redo_without_geometry_changes() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    document.host_undo.pending.store(true, Ordering::Release);
    let editor = owner.editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(64);
    let sink = UiSink {
        view_id: "parameter-history".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let before = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    let track = before["tracks"][0]["id"].clone();
    call(
        &editor,
        &sink,
        &rx,
        2,
        "get_param_frames",
        json!({"trackId":track,"param":"hifigan_tension","startFrame":0,"frameCount":4,"binary":false}),
    );
    call(
        &editor,
        &sink,
        &rx,
        3,
        "begin_undo_group",
        json!({"label":"curve"}),
    );
    call(
        &editor,
        &sink,
        &rx,
        4,
        "set_param_frames",
        json!({"trackId":track,"param":"hifigan_tension","startFrame":0,"values":[35.,35.],"checkpoint":false}),
    );
    call(
        &editor,
        &sink,
        &rx,
        5,
        "set_param_frames",
        json!({"trackId":track,"param":"hifigan_tension","startFrame":2,"values":[45.,45.],"checkpoint":false}),
    );
    call(&editor, &sink, &rx, 6, "end_undo_group", json!({}));
    let undo = call(&editor, &sink, &rx, 7, "history_step", json!({"delta":-1}));
    assert_eq!(
        undo["clips"][0]["start_sec"],
        before["clips"][0]["start_sec"]
    );
    let cleared = call(
        &editor,
        &sink,
        &rx,
        8,
        "get_param_frames",
        json!({"trackId":track,"param":"hifigan_tension","startFrame":0,"frameCount":4,"binary":false}),
    );
    assert!(cleared["edit"]
        .as_array()
        .unwrap()
        .iter()
        .all(|value| value.as_f64() == Some(0.)));
    call(&editor, &sink, &rx, 9, "history_step", json!({"delta":1}));
    let restored = call(
        &editor,
        &sink,
        &rx,
        10,
        "get_param_frames",
        json!({"trackId":track,"param":"hifigan_tension","startFrame":0,"frameCount":4,"binary":false}),
    );
    assert_eq!(restored["edit"], json!([35., 35., 45., 45.]));
    document.close();
}

struct ReleaseDsp(Option<mpsc::Sender<()>>);
impl Drop for ReleaseDsp {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}
/// 实际actor在DSP线程受控阻塞时仍处理读参、写参和getState屏障；不是神经模型速度测试。
#[test]
fn async_dsp_does_not_block_parameter_commands_or_state_barriers() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    document.host_undo.pending.store(true, Ordering::Release);
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let track = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    let (release, wait) = mpsc::channel();
    let mut release = ReleaseDsp(Some(release));
    let (started, ready) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let job = RenderTask::spawn(
        editor.submitted.load(Ordering::Acquire),
        editor.generation.load(Ordering::Acquire),
        cancel.clone(),
        move || {
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(3))
                .map_err(|error| error.to_string())?;
            Ok(ApplyOutcome::Published)
        },
    )
    .unwrap();
    ready.recv_timeout(ACTOR_REPLY_TIMEOUT).unwrap();
    {
        let mut active = editor.render_task.lock_or_recover();
        *active = Some(job);
        document.host_undo.pending.store(false, Ordering::Release);
    }
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(64);
    let sink = UiSink {
        view_id: "async-dsp-diagnostic".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let started = Instant::now();
    let frames = call(
        &editor,
        &sink,
        &rx,
        1,
        "get_param_frames",
        json!({"trackId":track,"param":"hifigan_tension","startFrame":0,"frameCount":4,"binary":false}),
    );
    assert_eq!(frames["ok"], true);
    call(
        &editor,
        &sink,
        &rx,
        2,
        "set_track_state",
        json!({"trackId":track,"volume":0.5}),
    );
    editor.flush().unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "编辑命令不应等待受控DSP任务: {:?}",
        started.elapsed()
    );
    assert!(
        cancel.load(Ordering::Acquire),
        "成功入队的新编辑必须取消旧DSP任务"
    );
    release.0.take().unwrap().send(()).unwrap();
    document.close();
    assert!(
        editor.render_task.lock_or_recover().is_none(),
        "关闭完成前必须回收DSP任务"
    );
}

/// **状态快照必须同时报告"在渲染"与进度。**
///
/// 【为什么这是状态栏修复的后端契约】`playback_rendering_state` 事件用
/// `try_send`，队列满就丢；丢一个 `active:true` 后状态栏就再也不会亮。
/// 快照是自愈通道，因此它必须自己带 `rendering_active` 与 `render_progress`。
#[test]
fn render_state_reports_active_and_progress() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    let (release, wait) = mpsc::channel();
    let (started, ready) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let ticket = editor.submitted.load(Ordering::Acquire);
    let job = RenderTask::spawn(
        ticket,
        editor.generation.load(Ordering::Acquire),
        cancel,
        move || {
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(3))
                .map_err(|error| error.to_string())?;
            Ok(ApplyOutcome::Published)
        },
    )
    .unwrap();
    ready.recv_timeout(ACTOR_REPLY_TIMEOUT).unwrap();
    {
        let mut active = editor.render_task.lock_or_recover();
        *active = Some(job);
        // 【必须记下开始时刻】状态片读的是"这一轮活过门槛了吗"，不是"有没有任务对象"
        // （见 `RENDER_VISIBLE_AFTER_MS`）。只装任务不记时刻，读侧看到的是"刚建起来"，
        // 于是这条用例测的就成了另一条判据。
        editor.note_render_started();
        // 【进度必须带上"它是哪一轮作业的"】`state()` 只报**当前作业**的读数：
        // 没有票据（Capture 那种没有进度回调的作业）或票据过期（被取代）时一律
        // `null`。所以这一组原子量必须一起写 —— 只写数值的旧写法描述的是一份
        // 无法归属的读数，而那正是"一直 100%"的成因。
        editor.render_ticket.store(ticket, Ordering::Release);
        editor
            .render_progress_ticket
            .store(ticket, Ordering::Release);
        editor
            .render_stage
            .store(Stage::Synthesizing.encode(), Ordering::Release);
        // ARA 的 apply 作业**有**进度来源；Capture 那一支没有（见 `start_capture_render`）。
        editor
            .render_progress_tracked
            .store(true, Ordering::Release);
        editor
            .render_progress_bits
            .store(0.5_f64.to_bits(), Ordering::Release);
    }
    // 【等门槛】见 `RENDER_VISIBLE_AFTER_MS`：状态片只认"活过 250 ms"的作业。
    // 短于它的那一轮是"看不见的工作"（拖动 clip 时的空模型），不该占用状态栏。
    std::thread::sleep(Duration::from_millis(RENDER_VISIBLE_AFTER_MS + 50));
    let state = editor.state();
    assert_eq!(state["rendering_active"], true);
    assert_eq!(state["render_progress"], 0.5);
    assert_eq!(state["render_stage"], "synthesizing");
    assert_eq!(state["render_pass"], ticket);
    // 任务结束后进度必须回到 null（下一次渲染不能继承 100%）。
    release.send(()).unwrap();
    let deadline = Instant::now() + ACTOR_REPLY_TIMEOUT;
    while editor.complete_render().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let state = editor.state();
    assert_eq!(state["rendering_active"], false);
    assert!(state["render_progress"].is_null());
    // 票据与阶段也必须归零：留着它们，下一次作业的 0% 会被"不得回退"挡住。
    assert_eq!(state["render_pass"], 0);
    assert!(state["render_stage"].is_null());
    document.close();
}

/// 完成结果与计算线程独立，取消位始终保留，不能把被新编辑取代的成功计算标成已应用。
#[test]
fn async_dsp_completion_retains_ticket_generation_and_cancellation() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    document.host_undo.pending.store(true, Ordering::Release);
    let editor = owner.editor_session().unwrap();
    let cancel = Arc::new(AtomicBool::new(true));
    let job = RenderTask::spawn(41, 17, cancel, || Ok(ApplyOutcome::Published)).unwrap();
    {
        let mut active = editor.render_task.lock_or_recover();
        assert!(active.is_none());
        *active = Some(job);
    }
    // The render worker is a real OS thread; on a loaded CI runner it can
    // take well over a second to observe the cancel flag and publish its
    // result.  Use the shared actor deadline instead of a 1 s busy-wait —
    // the invariant under test is the ticket/generation/cancel payload,
    // not how quickly the scheduler runs.
    let deadline = Instant::now() + ACTOR_REPLY_TIMEOUT;
    loop {
        if let Some((generation, ticket, cancelled, result)) = editor.complete_render() {
            assert_eq!((generation, ticket), (17, 41));
            assert!(cancelled);
            assert!(result.is_ok());
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    document.close();
}

/// 宿主音量只影响GUI；参数提交不能把item增益再交给内核烘焙。
#[test]
fn host_clip_gain_display_is_removed_before_parameter_commit() {
    let (_model, owner, _id) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let mut display = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clone();
    display.clips[0].gain = 0.5;
    display.clips[0].takes[0].gain = 0.5;
    let native = editor.native_timeline(display).unwrap();
    assert_eq!(native.clips[0].gain, 1.);
    assert_eq!(native.clips[0].takes[0].gain, 1.);
    editor.close();
}

/// **不变量：派生发布不是"每轮都算一次版本推进"。**
///
/// 【为什么这是回归】Capture 的 `capture_prepare_job` 在每一轮渲染开头都会
/// `complete_cached_analysis`，而后者对 Capture 无条件调用本函数。若这里无条件
/// 推进 `timeline_revision`，渲染版本就会在每次渲染结束时再前进一格 —— 下一轮
/// 准备必然判定"输入变了"，于是无限重渲染，状态栏一直显示「渲染中」。
/// 这条测试直接钉住"内容没变 ⇒ 版本不动；内容变了 ⇒ 版本前进"。
#[test]
fn a_derived_publish_only_advances_the_render_revision_when_content_changes() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().unwrap();
    session.ensure_loaded(true).unwrap();
    // 第一次建立指纹基线；它允许推进一次。
    session.publish_timeline_derived();
    let before = session.timeline_revision();
    session.publish_timeline_derived();
    assert_eq!(
        session.timeline_revision(),
        before,
        "同一份内容重复发布不得推进渲染版本"
    );
    {
        let mut timeline = session
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        timeline.bpm = if timeline.bpm.is_finite() && timeline.bpm > 0.0 {
            timeline.bpm + 1.0
        } else {
            120.0
        };
    }
    session.publish_timeline_derived();
    assert!(
        session.timeline_revision() > before,
        "内容真的变了，渲染版本必须前进"
    );
    session.close();
}

/// **宿主旁通这个 FX 之后，编辑落定**不许**再排一次后台作业。**
///
/// 【为什么门必须在 `prepare_apply` 而不是只在 `prepare()`】后者挡的是"宿主播放时
/// 要的那份快照"；而用户编辑落定之后跑的是另一条链：
///
///   publish_timeline → start_render → prepare_apply →
///   apply_workspace_edits_with_progress → render_with_progress → mix_interleaved
///
/// 这条链**一次都没有** `prepare()`。把门只放在那里，用户旁通了 FX，编辑完照旧
/// 渲染一整次神经合成 —— 而宿主根本不会来取输出。
#[test]
fn a_bypassed_fx_never_queues_a_background_job() {
    use crate::host::reaper::FxBypass;
    let (model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    // ① 读数未知（非 REAPER 宿主 / 读不出来）⇒ 行为必须与改动前**逐字相同**：
    //    照常走原路。跳过渲染会让所有这类宿主静音。
    owner.set_host_bypass_for_tests(FxBypass::Unknown);
    assert!(
        !matches!(editor.prepare_apply(), Ok(None)),
        "Unknown 绝不能被当成旁通（那会让不支持这一族读数的宿主静音）"
    );
    // ② 确定旁通 ⇒ 不排作业，但**必须收口**：`applied = generation`，否则
    //    `pending` 恒真，状态栏永远显示"正在应用"。
    owner.set_host_bypass_for_tests(FxBypass::Bypassed);
    let generation = editor.generation.load(Ordering::Acquire);
    editor.applied.store(0, Ordering::Release);
    editor.render_requested.store(true, Ordering::Release);
    assert!(
        matches!(editor.prepare_apply(), Ok(None)),
        "旁通时不得排后台作业"
    );
    assert_eq!(
        editor.applied.load(Ordering::Acquire),
        generation,
        "跳过得收口，否则 pending 永远为真"
    );
    assert!(
        !editor.render_requested.load(Ordering::Acquire),
        "跳过了就不能留着待办（解除旁通由 `rearm_render` 重新排队）"
    );
    // ③ 解除旁通 ⇒ 读数回到 active，门不再挡。
    owner.set_host_bypass_for_tests(FxBypass::Active);
    assert!(
        !matches!(editor.prepare_apply(), Ok(None)),
        "解除旁通之后必须恢复原路"
    );
    drop(model);
    editor.close();
}

/// **进度只属于当前作业，而且只有 `synthesizing` 阶段才有百分比。**
///
/// 【为什么这三条要一起钉】用户报的是"要么没有百分比，要么一直 100%"，而三个
/// 判据各自能造出其中一种：
///   * 没有作业票据 ⇒ Capture 那种"没有进度来源"的作业会报一个永远不动的 0%；
///   * 票据不是当前作业 ⇒ 被取代的作业的读数冒充当前作业；
///   * `publishing` 阶段仍报百分比 ⇒ 混音算完到发布之间那段"渲染中 100%"。
#[test]
fn progress_is_reported_for_the_current_job_only_while_synthesizing() {
    let (model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    let read = || {
        let state = editor.state();
        (
            state["render_progress"].clone(),
            state["render_stage"].clone(),
            state["render_pass"].clone(),
        )
    };
    // ① 没有作业：没有进度，也没有阶段。
    let (progress, stage, pass) = read();
    assert!(progress.is_null(), "没有作业就没有进度：{progress}");
    assert!(stage.is_null(), "没有作业就没有阶段：{stage}");
    assert_eq!(pass.as_u64(), Some(0), "没有作业时票据为 0");
    // ② 作业刚起步（`Preparing`）：阶段明确，但**不报**百分比。
    editor.render_ticket.store(7, Ordering::Release);
    editor
        .render_stage
        .store(Stage::Preparing.encode(), Ordering::Release);
    editor
        .render_progress_bits
        .store(0.0_f64.to_bits(), Ordering::Release);
    editor.render_progress_ticket.store(7, Ordering::Release);
    *editor.render_task.lock_or_recover() = None;
    // `state()` 的 `rendering` 读的是 `render_task`，这里没有真任务 —— 所以先断言
    // 进度**不因票据而泄露**，再用下面几支覆盖有任务的形状（判据本身是纯读原子）。
    assert!(read().0.is_null(), "没有在跑的任务就不该报进度");
    // ③ 合成中：0 是**真读数**（"刚开始"），必须报出来。
    assert_eq!(
        editor_progress_from(&editor, Stage::Synthesizing, 0.0, 7, 7),
        Some(0.0),
        "0% 是真读数，不是「没有进度」"
    );
    // ④ 发布阶段：算完了但作业还没结束 ⇒ 报 `null`（不再冒充 100%）。
    assert_eq!(
        editor_progress_from(&editor, Stage::Publishing, 1.0, 7, 7),
        None,
        "发布阶段报百分比就是那句「渲染中 100%」"
    );
    // ⑤ 票据过期（被新作业取代）：旧作业的读数不得冒充当前作业。
    assert_eq!(
        editor_progress_from(&editor, Stage::Synthesizing, 0.4, 6, 7),
        None,
        "被取代的作业不得泄露它的进度"
    );
    // ⑥ 恢复现场。
    editor.render_ticket.store(0, Ordering::Release);
    editor.render_progress_ticket.store(0, Ordering::Release);
    editor
        .render_stage
        .store(Stage::Idle.encode(), Ordering::Release);
    drop(model);
    editor.close();
}

/// 写一组"作业票据 / 阶段 / 进度"，再按 `state()` 的判据读回来。
///
/// 【为什么不直接调 `state()`】它的 `rendering` 读的是 `render_task` 里有没有真任务，
/// 而那个任务要真的拉起一条 DSP 线程才存在。判据本身（`visible_render_progress`）
/// 是**同一份**代码，所以这里固定 `rendering = true`，只让票据与阶段参与判断。
fn editor_progress_from(
    editor: &EditorSession,
    stage: Stage,
    value: f64,
    progress_ticket: u64,
    current_ticket: u64,
) -> Option<f64> {
    editor
        .render_progress_bits
        .store(value.to_bits(), Ordering::Release);
    editor
        .render_progress_ticket
        .store(progress_ticket, Ordering::Release);
    editor
        .render_ticket
        .store(current_ticket, Ordering::Release);
    editor.render_stage.store(stage.encode(), Ordering::Release);
    // ARA 的 apply 作业有进度来源（Capture 没有）；判据本身在 `visible_render_progress`。
    editor
        .render_progress_tracked
        .store(true, Ordering::Release);
    editor.visible_render_progress(true)
}

/// **不变量：慢命令不进 actor 队列，回执照常到达，票据一个数都不动。**
///
/// 【为什么这是回归测试】基准测试此前在 actor 上同步执行 31–134 秒，于是同队列上的
/// 每一次编辑与轮询都排队到期。这里用**透传车道**（回执但不真的跑推理，见
/// `slow_lane::tests::Passthrough`）证明三件事：回执到达调用方、`submitted` /
/// `processed` 不动、actor 在慢命令之后照常服务普通命令。
#[test]
fn a_slow_command_replies_without_touching_the_actor_queue() {
    let _passthrough = crate::editor::slow_lane::tests::Passthrough::enable();
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let (reply, rx) = mpsc::channel();
    let (events, event_receiver) = mpsc::sync_channel(64);
    let sink = UiSink {
        view_id: "slow-lane-diagnostic".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let submitted = editor.submitted.load(Ordering::Acquire);
    let processed = editor.processed.load(Ordering::Acquire);
    let value = call(&editor, &sink, &rx, 1, "run_vocoder_benchmark", json!({}));
    assert_eq!(
        value["dry_run"], true,
        "慢车道必须回执（透传模式下不真的跑推理）"
    );
    assert_eq!(
        editor.submitted.load(Ordering::Acquire),
        submitted,
        "慢命令不是用户编辑，不得推进票据"
    );
    assert_eq!(editor.processed.load(Ordering::Acquire), processed);
    // actor 仍然活着：紧接着的一条普通命令照常得到回答。
    let track = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    let frames = call(
        &editor,
        &sink,
        &rx,
        2,
        "get_param_frames",
        json!({"trackId":track,"param":"hifigan_tension","startFrame":0,"frameCount":4,"binary":false}),
    );
    assert!(frames["edit"].is_array(), "{frames}");
    drop(event_receiver);
    document.close();
}

/// **不变量：基线没变时，重复的分析完成回调是彻底 no-op。**
///
/// 【为什么这是回归】旧实现把"任意根有分析键"当成 `changed = true` 并在收尾
/// `render_requested.store(true)`；而该收尾被渲染入口 `prepare_apply`、每次
/// `get_timeline_state` 的 `ensure_loaded` 反复调用，于是"渲染刚结束又被排回来"
/// 自激循环，REAPER 空闲时状态栏也一直闪「渲染中」。
/// 稳态（`changed = false`）下，版本计数、显示刷新、渲染请求都必须原地不动。
#[test]
fn an_unchanged_analysis_baseline_is_a_complete_no_op() {
    let (model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    editor.render_requested.store(false, Ordering::Release);
    let bumps = editor.revision_bumps_analysis.load(Ordering::Relaxed);
    // changed = false（没有新基线）—— 稳态下旧实现会把"有分析键"当成
    // changed 并在这里无条件 store(true) / 刷新显示。现在必须是彻底 no-op。
    editor.note_analysis_baseline_published(false);
    editor.note_analysis_baseline_published(false);
    assert!(
        !editor.render_requested.load(Ordering::Acquire),
        "基线没变时不得请求渲染"
    );
    assert_eq!(
        editor.revision_bumps_analysis.load(Ordering::Relaxed),
        bumps,
        "基线没变时不得推进分析版本计数"
    );
    editor.close();
    model.session().close();
}

#[test]
fn derived_publication_deduplicates_metadata_but_keeps_audio_updates() {
    let (model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    editor.publish_timeline_derived();
    editor.render_requested.store(false, Ordering::Release);
    editor.syllable_revision.fetch_add(1, Ordering::AcqRel);
    editor.publish_timeline_derived();
    assert!(!editor.render_requested.load(Ordering::Acquire));
    editor.render_requested.store(true, Ordering::Release);
    editor.publish_timeline_derived();
    assert!(
        editor.render_requested.load(Ordering::Acquire),
        "never cancel queued audio work"
    );
    editor.render_requested.store(false, Ordering::Release);
    {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let root = timeline.tracks[0].id.clone();
        timeline.ensure_params_for_root(&root);
        timeline
            .params_by_root_track
            .get_mut(&root)
            .unwrap()
            .dyn_orig_key = Some("new-baseline".into());
    }
    editor.publish_timeline_derived();
    assert!(
        !editor.render_requested.load(Ordering::Acquire),
        "键换了而曲线没换：渲染输出逐位不变，不得请求渲染（键只是组装簿记，\
         真基线的到达通过曲线内容本身推进指纹）"
    );
    editor.render_requested.store(false, Ordering::Release);
    {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let root = timeline.tracks[0].id.clone();
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        // 分析基线"到达"在真实流程里就是曲线从无到有/由旧变新 —— 这里按同一形状喂
        // （push 一帧；夹具里 dyn_orig 可能还是空的，first_mut 不保证有值）。
        params.dyn_orig.push(1.0);
    }
    editor.publish_timeline_derived();
    assert!(
        editor.render_requested.load(Ordering::Acquire),
        "baseline completion must render"
    );
    editor.render_requested.store(false, Ordering::Release);
    model
        .session()
        .editor_audio_revision
        .fetch_add(1, Ordering::AcqRel);
    editor.publish_timeline_derived();
    assert!(
        editor.render_requested.load(Ordering::Acquire),
        "new authorized PCM must render"
    );
    model.session().close();
}

/// **不变量：52 条 Clip 的批量分析只冻结一次，且每条 Clip 都有自己的在途记录。**
///
/// 【为什么这是回归测试】批量协议最容易写错的地方是"合并"：按源文件合并
/// 推理窗口是对的，按 Clip 合并请求是错的 —— 那样只有一条 Clip 会拿到结果。
/// 这里用 52 条共享同一份源的 Clip 断言槽位数与在途记录数都等于 52。
#[test]
fn a_batch_of_52_clips_freezes_one_request_per_clip() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let (reply, _replies) = mpsc::channel();
    let (events, _events) = mpsc::sync_channel(64);
    let sink = UiSink {
        view_id: "batch-syllable".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let template = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clips[0]
        .clone();
    {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        timeline.clips.clear();
        for index in 0..52 {
            let mut clip = template.clone();
            clip.id = format!("batch-clip-{index}");
            clip.start_sec = index as f64 * 0.1;
            if let Some(take) = clip.takes.first_mut() {
                take.id = format!("batch-take-{index}");
                take.syllable_analysis = None;
            }
            timeline.clips.push(clip);
        }
    }
    let ids = (0..52)
        .map(|index| format!("batch-clip-{index}"))
        .collect::<Vec<_>>();
    let slots = editor
        .begin_syllable_analysis_batch(&ids, 9001, &sink)
        .expect("batch must freeze");
    assert_eq!(slots.len(), 52);
    let requests = slots
        .iter()
        .filter(|slot| matches!(slot, SyllableBatchSlot::Request(_)))
        .count();
    assert_eq!(requests, 52, "every clip must own one slow-lane request");
    assert_eq!(
        editor.syllable_flights.lock_or_recover().len(),
        52,
        "every clip must have its own in-flight record"
    );
}
