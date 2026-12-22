use super::*;
use hifishifter_plugin_core::sync;

/// The old frontend consumes base + position; a seek while stopped must also get the host
/// absolute position.
#[test]
fn host_cursor_is_absolute_once_and_tracks_stopped_seeks() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    // Clock projection is independent of analysis; mark the fixture loaded to avoid an async
    // ONNX warm-up for the four-frame source.
    editor.loaded.lock_or_recover().initialized = true;
    owner
        .clock
        .get()
        .unwrap()
        .update(&crate::block_context::BlockContext {
            sample_rate: 44100.,
            project_time_samples: 88200,
            ..Default::default()
        });
    let playback =
        super::super::super::commands::dispatch(&editor, "get_playback_state", json!({})).unwrap();
    // Playback position is asserted at once, the timeline eventually: the former reads the
    // clock projection synchronously, the latter is a snapshot written by the background
    // projection thread (an immediate assertion flaked on 4-core CI).
    let deadline = Instant::now() + PROJECTION_CATCH_UP;
    let playhead = loop {
        let timeline =
            super::super::super::commands::dispatch(&editor, "get_timeline_state", json!({}))
                .unwrap();
        if timeline["playhead_sec"].as_f64() == Some(2.) {
            break timeline["playhead_sec"].clone();
        }
        assert!(
            Instant::now() < deadline,
            "时间线播放头没有跟上宿主时钟: {}",
            timeline["playhead_sec"]
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    editor.close();
    assert_eq!(
        playback["base_sec"].as_f64().unwrap() + playback["position_sec"].as_f64().unwrap(),
        2.
    );
    assert_eq!(playhead, 2.);
}
/// Host tempo / geometry notifications must reach the GUI without anyone clicking reload.
#[test]
fn host_changes_and_bpm_sync_automatically_without_reloading() {
    let (model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    let (reply, receiver) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "host-sync".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    call(
        &editor,
        &sink,
        &receiver,
        1,
        "get_timeline_state",
        json!({}),
    );
    owner
        .clock
        .get()
        .unwrap()
        .update(&crate::block_context::BlockContext {
            sample_rate: 44100.,
            tempo: Some(150.),
            ..Default::default()
        });
    let document = model.session();
    document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .as_mut()
        .unwrap()
        .clips[0]
        .start_sec = 2.;
    document.revision.fetch_add(1, Ordering::AcqRel);
    let deadline = Instant::now() + PROJECTION_CATCH_UP;
    loop {
        let synced = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone();
        if synced.clips[0].start_sec == 2. && synced.bpm == 150. {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "宿主改动没有自动同步: start={} bpm={}",
            synced.clips[0].start_sec,
            synced.bpm
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    editor.close();
}
/// Reversal is existing **host** state: it is materialized as usual (no isolation) and never
/// fails the whole session. History: `any(reversed)` once returned `Err` ("one reversed clip
/// means the plugin does not open"); `ReversePolicy::Isolate` only avoided killing the session
/// but never rendered reversed clips. Since F-4 (ARA reports mirrored coordinates), the seeding
/// layer flips the window back and the kernel reverse math takes the window, so `Materialize`.
#[test]
fn a_reversed_clip_is_materialized_instead_of_failing_the_session() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let mut timeline = document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    let clip = &mut timeline.as_mut().unwrap().clips[0];
    clip.set_reversed(true);
    clip.takes[0].reversed = true;
    drop(timeline);
    let editor = owner.editor_session().unwrap();
    // The session loads as usual: neither a whole failure nor isolation.
    wait_for_source_files(&editor);
    let loaded = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clone();
    let clip = &loaded.clips[0];
    assert!(clip.reversed(), "宿主事实要保留下来，界面才能显示倒放标记");
    assert!(
        clip.source_path().is_some(),
        "倒放 clip 现在照常物化：内核按反向窗口消费这份正向 PCM"
    );
    assert!(
        clip.takes.iter().all(|take| take.source_path.is_some()),
        "take 层同样带源引用（否则 normalize_takes 会把扁平投影清空）"
    );
    // Reversed clips take part in analysis: it reads the forward full source and assembly flips.
    assert!(
        editor
            .analysis_timeline()
            .clips
            .iter()
            .any(|c| c.reversed()),
        "倒放 clip 必须出现在分析时间线上"
    );
    // Playback observation keeps working (it used to be broken by the whole failure).
    owner
        .clock
        .get()
        .unwrap()
        .update(&crate::block_context::BlockContext {
            playing: true,
            sample_rate: 44100.,
            project_time_samples: 44100,
            ..Default::default()
        });
    let playing =
        super::super::super::commands::dispatch(&editor, "get_playback_state", json!({})).unwrap();
    assert_eq!(playing["is_playing"], true);
    owner.clock.get().unwrap().stopped();
    let state = editor.state();
    editor.close();
    assert_eq!(state["ready"], true, "会话必须处于就绪态，而不是报错态");
}
/// Direction / loop source / channel mode are render inputs ARA cannot express and **must**
/// take part in the workspace fingerprint: after a host reversal `prepare_job` only looks at
/// `PreparedVersion` and `ensure_loaded` only at the workspace projection, so neither reloaded
/// nor re-rendered and the user kept hearing the forward audio until a manual edit.
#[test]
fn render_facts_participate_in_the_workspace_projection() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let before = document.workspace_projection().unwrap();

    document.render_facts.lock_or_recover().items.insert(
        "item-1".into(),
        crate::host::geometry::RenderItemFacts {
            reversed: true,
            loop_enabled: false,
            channel_mode: 0,
            timestretch: false,
            content_fade_head: false,
            content_fade_tail: false,
        },
    );
    let after = document.workspace_projection().unwrap();
    assert_ne!(
        before, after,
        "宿主把一条 take 倒放必须改变工作区指纹，否则 ensure_loaded 会带着旧方向早退"
    );

    // Idempotent: projecting the same direction again must not change anything further.
    let again = document.workspace_projection().unwrap();
    assert_eq!(after, again, "同一份渲染事实必须产生同一个指纹");
    owner.editor_session().unwrap().close();
}

/// **Invariant: "not ready" inside an editing session is a deferral, not a host conflict.**
/// `ready` is reset to `false` by real content changes within the session, and the plugin's own
/// write-back triggers the same path; in-session means defer, only out-of-session is a conflict.
#[test]
fn a_mid_session_not_ready_window_is_deferred_instead_of_reported_as_a_conflict() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);

    // A real content change inside the session: `ready` is reset while no `endEditing` arrived.
    document.model_settled.store(false, Ordering::Release);
    document.editing_session.store(true, Ordering::Release);
    document.revision.fetch_add(1, Ordering::AcqRel);
    let deferred = editor.ensure_loaded(false);
    assert!(
        deferred.is_ok(),
        "会话中的未就绪必须暂缓（等 endEditing 收敛），不得报成宿主冲突：{deferred:?}"
    );

    // Same state but **not** in a session: the host really delivered no input, still a conflict.
    document.editing_session.store(false, Ordering::Release);
    let conflict = editor.ensure_loaded(false);
    assert!(
        conflict.is_err(),
        "非会话状态下的未就绪仍是真冲突，否则真正的宿主故障会被静默"
    );
    editor.close();
}
/// **If the host changes content and never settles, the window must stay usable, not stay in
/// Conflict forever.** `clear_renderers` resets `ready`, which only `remap_and_log` sets back on
/// `endEditing` / `notifyModelUpdates`; background restore and mid project load often send neither.
#[test]
fn an_observed_change_without_end_editing_keeps_publishing() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);

    // Host content change (time recorded), then no settle.
    document.clear_renderers();
    document.editing_session.store(false, Ordering::Release);
    document.revision.fetch_add(1, Ordering::AcqRel);
    let result = editor.ensure_loaded(false);
    assert!(
        result.is_ok(),
        "已观察到的内容变化必须继续发布最后一份时间线：{result:?}"
    );
    editor.close();
}

/// **ARA-only full chain**: with ARA but no native extension, loading must still yield a
/// timeline with media and the backend reports read-only `AraOnly`. Core acceptance of the
/// decoupling ("no REAPER" vs "REAPER without the API" used to be indistinguishable and always
/// gave an empty timeline): a document without `ui_tracks` drives a real session.
#[test]
fn an_ara_only_host_loads_a_timeline_with_media_and_reports_read_only() {
    use hifishifter_kernel::editor::host::HostKind;
    let (model, owner, _identity) = fixture();
    let document = model.session();
    // Premise: an ARA-only host has no host inventory at all.
    assert!(document.ui_tracks_snapshot().is_empty());
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);

    // Backend identity: no native adapter means ARA-only with read-only clip geometry.
    let backend = owner.host_backend();
    assert_eq!(backend.kind(), HostKind::AraOnly);
    assert!(backend.native().is_none());
    let caps = backend.capabilities();
    assert!(caps.clip_geometry, "ARA 直接给出 region 几何");
    assert!(!caps.clip_write, "ARA-only 后端不得宣称可写片段几何");

    // Timeline: the clip carries media identity, not the "waiting for host audio" placeholder.
    let timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clone();
    assert_eq!(timeline.clips.len(), 1, "ARA-only 也必须出时间线");
    let source = timeline.clips[0]
        .source_path()
        .clone()
        .expect("ARA 授权 PCM 必须给出媒体路径，而不是占位");
    // The plugin materializes the ARA-authorized PCM into a session-local wav (`source_path`).
    assert!(
        source.ends_with(".wav"),
        "媒体路径应指向物化后的本地 PCM：{source}"
    );
    // Waveform and render input share one authorized PCM: getting the source proves both work.
    assert_eq!(
        editor.check_source(&source),
        SourceCheck::Ready,
        "授权 PCM 必须已物化，波形/渲染输入才可用"
    );
    document.close();
}
/// Real-host forward rates are no longer blocked by the GUI; the take's source window and the
/// project duration keep their own coordinates.
#[test]
fn forward_time_stretch_loads_the_real_host_geometry_in_original_gui_state() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    {
        let mut timeline = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip = &mut timeline.as_mut().unwrap().clips[0];
        clip.length_sec = 8.0 / 44100.0;
        clip.takes[0].playback_rate = 0.5;
        clip.normalize_takes();
    }
    {
        let mut regions = document.regions.lock_or_recover();
        for region in regions.values_mut() {
            region.duration_in_playback_time = 8.0 / 44100.0;
            region.is_timestretch_enabled = true;
        }
    }
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    assert_eq!(timeline.clips[0].playback_rate(), 0.5);
    assert_eq!(timeline.clips[0].length_sec, 8.0 / 44100.0);
    drop(timeline);
    editor.close();
}

/// With continuous read-only GUI requests, the auto apply due at 150 ms still goes first and
/// does not wait for an idle FIFO.
#[test]
fn automatic_apply_is_not_starved_by_continuous_read_only_requests() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "read-flood".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let loaded = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    call(
        &editor,
        &sink,
        &rx,
        2,
        "set_track_state",
        json!({"trackId":loaded["tracks"][0]["id"],"volume":0.5}),
    );
    let running = Arc::new(AtomicBool::new(true));
    let flag = running.clone();
    let client = editor.clone();
    let view = sink.clone();
    let poller = std::thread::spawn(move || {
        while flag.load(Ordering::Acquire) {
            let _ = client.enqueue(UiRequest {
                id: 99,
                command: "get_ui_settings".into(),
                args: json!({}),
                sink: view.clone(),
                link: None,
            });
            std::thread::yield_now();
        }
    });
    let began = Instant::now();
    while editor.applied.load(Ordering::Acquire) < 1 && began.elapsed() < ACTOR_REPLY_TIMEOUT {
        rx.try_iter().for_each(drop);
        std::thread::sleep(Duration::from_millis(5));
    }
    let applied = editor.applied.load(Ordering::Acquire);
    running.store(false, Ordering::Release);
    poller.join().unwrap();
    document.close();
    assert!(applied >= 1, "不断只读轮询不能饿死已经到期的应用");
}
/// While real synthesis occupies the actor, playback-state queries must not wait for the edit
/// timeline lock; the parameter authority still uses the normal queue.
#[test]
fn playback_observation_does_not_wait_for_actor_timeline_or_render() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    document.clock.publish_host(3.125, true);
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(4);
    let sink = UiSink {
        view_id: "fast-transport".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let held = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    editor
        .enqueue(UiRequest {
            id: 1,
            command: "get_playback_state".into(),
            args: json!({}),
            sink: sink.clone(),
            link: None,
        })
        .unwrap();
    let response = rx.recv_timeout(Duration::from_millis(200)).unwrap();
    drop(held);
    assert_eq!(response["value"]["position_sec"], 3.125);
    assert_eq!(response["value"]["is_playing"], true);
    document.close();
    assert!(editor
        .enqueue(UiRequest {
            id: 2,
            command: "get_playback_state".into(),
            args: json!({}),
            sink,
            link: None
        })
        .is_err());
}
/// **While the model has not settled, this round is "superseded", not "render failed".** The
/// old code asked `ready` at the render entry and reported `Conflict: host model changed during
/// automatic apply` (code 17), flashing a red text, burning the replay budget and backing off to
/// 5 s on every host content change although nothing had been computed. Recovery must be
/// automatic: after the model settles, auto render applies the generation without a reload.
#[test]
fn a_round_before_the_model_settles_is_retried_without_reload() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "render-retry".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let loaded = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    // Host temporarily not ready: the render fails temporarily (local, not a document fault).
    document.model_settled.store(false, Ordering::Release);
    call(
        &editor,
        &sink,
        &rx,
        2,
        "set_track_state",
        json!({"trackId":loaded["tracks"][0]["id"],"volume":0.5}),
    );
    // Superseded is silent: no red text and nothing in `self.error` (terminal errors only);
    // `clear_render_error` runs, so "stays empty" is asserted.
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(300) {
        let reported = editor.render_error.lock_or_recover().clone();
        assert!(reported.is_none(), "模型未收口不是渲染失败：{reported:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(editor.error.lock_or_recover().is_none());
    assert_eq!(editor.applied.load(Ordering::Acquire), 0);
    // Host ready again: the automatic retry must recover by itself, without a reload.
    document.model_settled.store(true, Ordering::Release);
    let began = Instant::now();
    while editor.applied.load(Ordering::Acquire) < 1 {
        assert!(
            began.elapsed() < ACTOR_REPLY_TIMEOUT,
            "{:?}",
            editor.state()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(editor.render_error.lock_or_recover().is_none());
    document.close();
}
/// HiFiGAN breath / tension / formant without hand-drawn pitch also **require** the original
/// line; None and pure mixing do not. Asserts the static kernel criterion
/// (`does_clip_need_processor_render`), not `requires_analysis`, which is dynamic and timing
/// dependent; the dynamic half is pinned kernel-side by
/// `a_root_whose_line_can_never_be_produced_stops_blocking_the_render`.
#[test]
fn effect_only_analysis_gate_does_not_block_none_or_plain_mix() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let mut timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clone();
    let root = timeline.tracks[0].id.clone();
    timeline.ensure_params_for_root(&root);
    timeline.tracks[0].pitch_analysis_algo = PitchAnalysisAlgo::NsfHifiganOnnx;
    timeline.tracks[0].compose_enabled = true;
    let needs_render = |timeline: &TimelineState| {
        timeline.clips.iter().any(|clip| {
            hifishifter_kernel::pitch_editing::does_clip_need_processor_render(
                timeline,
                clip,
                clip.start_sec,
            )
        })
    };
    for effect in ["breath_enabled", "hifigan_tension", "formant_shift_cents"] {
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        params.extra_params.clear();
        params.extra_curves.clear();
        if effect == "breath_enabled" {
            params.extra_params.insert(effect.into(), 1.);
        } else {
            params.extra_curves.insert(effect.into(), vec![100.; 200]);
            if effect == "hifigan_tension" {
                params.extra_params.insert("breath_enabled".into(), 1.);
            }
        }
        params.pitch_orig_key = None;
        assert!(!params.pitch_edit_user_modified);
        assert!(
            needs_render(&timeline),
            "{effect}缺原线必须要求处理器渲染（否则效果会被静默丢掉）"
        );
        timeline.tracks[0].pitch_analysis_algo = PitchAnalysisAlgo::None;
        assert!(
            !needs_render(&timeline),
            "算法为 None 时纯混音不该要求处理器"
        );
        timeline.tracks[0].pitch_analysis_algo = PitchAnalysisAlgo::NsfHifiganOnnx;
    }
    let params = timeline.params_by_root_track.get_mut(&root).unwrap();
    params.extra_params.clear();
    params.extra_curves.clear();
    assert!(
        !needs_render(&timeline),
        "没有曲线也没有效果 ⇒ 不要求处理器"
    );
    assert!(
        !editor.requires_analysis(&timeline),
        "没有任何东西要求原线 ⇒ 绝不能把渲染判成 pending"
    );
    editor.close();
}
