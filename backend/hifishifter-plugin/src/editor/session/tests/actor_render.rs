use super::*;
use hifishifter_plugin_core::sync;

/// A pending stretch is reported once when it lasts long enough, then never again.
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

/// **Budget exhaustion is only a backoff, not a permanent stop of auto render.** It used to
/// set `settled = true`, after which auto render never started again; 8 retries at 150 ms
/// only mean "the host kept changing for 1.2 s" (Cubase 15 froze on a transient error).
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

/// Parameter undo/redo goes through the actor history, not host geometry; several block curves
/// in one group are undone once.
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
/// The real actor still serves parameter reads/writes and the getState barrier while the DSP
/// thread is blocked in a controlled way; not a neural model speed test.
#[test]
fn async_dsp_does_not_block_parameter_commands_or_state_barriers() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    document.host_undo.pending.store(true, Ordering::Release);
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let track = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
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

/// **The state snapshot must report both "rendering" and progress**: events use `try_send` and
/// may be dropped, so the self-healing snapshot carries `rendering_active` and `render_progress`.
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
        // Record the start time: the chip reads "did this round outlive the threshold" (see
        // `RENDER_VISIBLE_AFTER_MS`), not "is there a task object".
        editor.note_render_started();
        // Progress must say which job it belongs to: `state()` reports the current job only
        // (no ticket or an expired one gives `null`), so write the whole group of atomics.
        editor.render_ticket.store(ticket, Ordering::Release);
        editor
            .render_progress_ticket
            .store(ticket, Ordering::Release);
        editor
            .render_stage
            .store(Stage::Synthesizing.encode(), Ordering::Release);
        // ARA apply jobs have a progress source; Capture does not (see `start_capture_render`).
        editor
            .render_progress_tracked
            .store(true, Ordering::Release);
        editor
            .render_progress_bits
            .store(0.5_f64.to_bits(), Ordering::Release);
    }
    // Wait for the threshold (`RENDER_VISIBLE_AFTER_MS`): shorter rounds are invisible work.
    std::thread::sleep(Duration::from_millis(RENDER_VISIBLE_AFTER_MS + 50));
    let state = editor.state();
    assert_eq!(state["rendering_active"], true);
    assert_eq!(state["render_progress"], 0.5);
    assert_eq!(state["render_stage"], "synthesizing");
    assert_eq!(state["render_pass"], ticket);
    // After the task ends progress returns to null (the next render must not inherit 100%).
    release.send(()).unwrap();
    let deadline = Instant::now() + ACTOR_REPLY_TIMEOUT;
    while editor.complete_render().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let state = editor.state();
    assert_eq!(state["rendering_active"], false);
    assert!(state["render_progress"].is_null());
    // Ticket and stage reset too, or the next job's 0% is blocked by "no going back".
    assert_eq!(state["render_pass"], 0);
    assert!(state["render_stage"].is_null());
    document.close();
}

/// The completion result is independent of the compute thread and the cancel bit is kept; a
/// successful computation superseded by a new edit must not be marked applied.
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

/// Host volume only affects the GUI; a parameter commit must not hand item gain to the kernel
/// to bake again.
#[test]
fn host_clip_gain_display_is_removed_before_parameter_commit() {
    let (_model, owner, _id) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let mut display = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clone();
    display.clips[0].set_gain(0.5);
    display.clips[0].takes[0].gain = 0.5;
    let native = editor.native_timeline(display).unwrap();
    assert_eq!(native.clips[0].gain(), 1.);
    assert_eq!(native.clips[0].takes[0].gain, 1.);
    editor.close();
}

/// **Invariant: a derived publish does not advance the version every round.** Capture calls
/// `complete_cached_analysis` at the start of every render; advancing `timeline_revision`
/// unconditionally would re-render forever. Pins: content unchanged, version unchanged;
/// content changed, version advances.
#[test]
fn a_derived_publish_only_advances_the_render_revision_when_content_changes() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().unwrap();
    session.ensure_loaded(true).unwrap();
    // The first call establishes the fingerprint baseline and may advance once.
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
            .lock_or_recover_ranked(sync::LockRank::Timeline);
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

/// **After the host bypasses this FX, a settled edit must not queue a background job.** The
/// gate must sit in `prepare_apply`, not only in `prepare()`: the chain publish_timeline ->
/// start_render -> prepare_apply -> apply_workspace_edits_with_progress -> render_with_progress
/// -> mix_interleaved never calls `prepare()`.
#[test]
fn a_bypassed_fx_never_queues_a_background_job() {
    use crate::host::reaper::FxBypass;
    let (model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    // 1. Unknown reading (non-REAPER host / unreadable): behave exactly as before; skipping
    //    would silence all such hosts.
    owner.set_host_bypass_for_tests(FxBypass::Unknown);
    assert!(
        !matches!(editor.prepare_apply(), Ok(None)),
        "Unknown 绝不能被当成旁通（那会让不支持这一族读数的宿主静音）"
    );
    // 2. Definite bypass: no job, but settle (`applied = generation`), or `pending` stays true.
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
    // 3. Un-bypass: the reading returns to active and the gate no longer blocks.
    owner.set_host_bypass_for_tests(FxBypass::Active);
    assert!(
        !matches!(editor.prepare_apply(), Ok(None)),
        "解除旁通之后必须恢复原路"
    );
    drop(model);
    editor.close();
}

/// **Progress belongs to the current job, and only the `synthesizing` stage has a percentage.**
/// Each criterion can produce one symptom: no ticket gives a stuck 0% for Capture, a foreign
/// ticket lets a superseded job pose as the current one, and `publishing` with a percentage is
/// "rendering 100%".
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
    // 1. No job: no progress, no stage.
    let (progress, stage, pass) = read();
    assert!(progress.is_null(), "没有作业就没有进度：{progress}");
    assert!(stage.is_null(), "没有作业就没有阶段：{stage}");
    assert_eq!(pass.as_u64(), Some(0), "没有作业时票据为 0");
    // 2. Job just started (`Preparing`): explicit stage, no percentage.
    editor.render_ticket.store(7, Ordering::Release);
    editor
        .render_stage
        .store(Stage::Preparing.encode(), Ordering::Release);
    editor
        .render_progress_bits
        .store(0.0_f64.to_bits(), Ordering::Release);
    editor.render_progress_ticket.store(7, Ordering::Release);
    *editor.render_task.lock_or_recover() = None;
    // `state()` reads `render_task` and there is no real task here: assert progress does not
    // leak through the ticket, then cover the with-task shapes below (the criterion reads atomics).
    assert!(read().0.is_null(), "没有在跑的任务就不该报进度");
    // 3. Synthesizing: 0 is a real reading ("just started") and must be reported.
    assert_eq!(
        editor_progress_from(&editor, Stage::Synthesizing, 0.0, 7, 7),
        Some(0.0),
        "0% 是真读数，不是「没有进度」"
    );
    // 4. Publishing: finished but the job is not over: `null` (no pretending to be 100%).
    assert_eq!(
        editor_progress_from(&editor, Stage::Publishing, 1.0, 7, 7),
        None,
        "发布阶段报百分比就是那句「渲染中 100%」"
    );
    // 5. Expired ticket (superseded): an old job's reading must not pose as the current job.
    assert_eq!(
        editor_progress_from(&editor, Stage::Synthesizing, 0.4, 6, 7),
        None,
        "被取代的作业不得泄露它的进度"
    );
    // 6. Restore state.
    editor.render_ticket.store(0, Ordering::Release);
    editor.render_progress_ticket.store(0, Ordering::Release);
    editor
        .render_stage
        .store(Stage::Idle.encode(), Ordering::Release);
    drop(model);
    editor.close();
}

/// Write a group of "job ticket / stage / progress" and read it back with `state()`'s criterion.
/// Not `state()` itself: its `rendering` needs a real task with a DSP thread; the criterion
/// (`visible_render_progress`) is the same code, so `rendering = true` is fixed here.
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
    // ARA apply jobs have a progress source (Capture does not); see `visible_render_progress`.
    editor
        .render_progress_tracked
        .store(true, Ordering::Release);
    editor.visible_render_progress(true)
}

/// **Invariant: slow commands stay out of the actor queue, the receipt still arrives and no
/// ticket moves.** Uses the passthrough lane (`slow_lane::tests::Passthrough`) to prove: the
/// receipt reaches the caller, `submitted` / `processed` stay put, and the actor serves normal
/// commands afterwards.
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
    // The MIDI export reads the session, so the actor freezes the timeline before the slow lane.
    let value = call(
        &editor,
        &sink,
        &rx,
        2,
        "export_pitch_to_midi",
        json!({"request": {
            "outputPath": std::env::temp_dir().join("hfs-slow-pitch.mid").to_string_lossy(),
            "tracks": [],
            "bpm": 120.0,
            "beatsPerBar": 4,
            "baseScale": "C",
            "projectScaleNotes": [],
            "segmentationMode": "auto"
        }}),
    );
    assert_eq!(value["dry_run"], true);
    assert_eq!(
        editor.submitted.load(Ordering::Acquire),
        submitted,
        "慢命令不是用户编辑，不得推进票据"
    );
    assert_eq!(editor.processed.load(Ordering::Acquire), processed);
    // The actor is alive: the next normal command is answered as usual.
    let track = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    let frames = call(
        &editor,
        &sink,
        &rx,
        3,
        "get_param_frames",
        json!({"trackId":track,"param":"hifigan_tension","startFrame":0,"frameCount":4,"binary":false}),
    );
    assert!(frames["edit"].is_array(), "{frames}");
    drop(event_receiver);
    document.close();
}

/// **Invariant: with an unchanged baseline a repeated analysis-completion callback is a complete
/// no-op.** Version counter, display refresh and render request must all stay put when
/// `changed = false` (the old code self-excited the render loop here).
#[test]
fn an_unchanged_analysis_baseline_is_a_complete_no_op() {
    let (model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    editor.render_requested.store(false, Ordering::Release);
    let bumps = editor.revision_bumps_analysis.load(Ordering::Relaxed);
    // changed = false (no new baseline): the old code treated "has analysis keys" as changed and
    // stored true unconditionally; it must be a complete no-op now.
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
            .lock_or_recover_ranked(sync::LockRank::Timeline);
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
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let root = timeline.tracks[0].id.clone();
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        // A baseline "arrival" is a curve going from nothing/old to new: feed the same shape
        // (push a frame; `dyn_orig` may be empty in the fixture, so `first_mut` is not guaranteed).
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

/// **Invariant: a batch analysis of 52 clips freezes once and each clip has its own in-flight
/// record.** Merging inference windows by source is right, merging requests by clip is wrong
/// (only one clip would get a result): 52 clips share one source and both counts must be 52.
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
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .clone();
    {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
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

/// 一次编辑只应安装一轮自动渲染。旧逻辑在渲染在途时按 `render_requested`
/// 反复延后 deadline，完成后这个无主 deadline 又会启动一轮没有请求的重复渲染。
#[test]
fn one_edit_starts_exactly_one_automatic_render() {
    let (model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let settle_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if !editor.state()["pending"].as_bool().unwrap()
            && editor.render_task.lock_or_recover().is_none()
        {
            break;
        }
        assert!(Instant::now() < settle_deadline, "{:?}", editor.state());
        std::thread::sleep(Duration::from_millis(10));
    }
    let track_id = editor
        .timeline
        .lock_or_recover_ranked(hifishifter_plugin_core::sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "one-render-per-edit".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let starts_before = editor.render_starts.load(Ordering::Acquire);
    call(
        &editor,
        &sink,
        &rx,
        1,
        "set_track_state",
        json!({"trackId": track_id, "volume": 0.5}),
    );
    let generation = editor.generation.load(Ordering::Acquire);
    let applied_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if editor.applied.load(Ordering::Acquire) == generation
            && !editor.state()["pending"].as_bool().unwrap()
        {
            break;
        }
        assert!(Instant::now() < applied_deadline, "{:?}", editor.state());
        std::thread::sleep(Duration::from_millis(10));
    }
    // 旧 deadline 约 50 ms 后就会点火；等足并直接数任务安装次数，
    // 免得重复渲染在 `rendering` 可见阈值之前以 `pending=false` 藏身。
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        editor.render_starts.load(Ordering::Acquire) - starts_before,
        1,
        "一次编辑必须只安装一轮自动渲染"
    );
    model.session().close();
}
