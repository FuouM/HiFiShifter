use super::*;
use hifishifter_plugin_core::sync;

/// A production route tail block still enters the authority after the view closes; it is saved
/// even if render fails, and shared undo restores audio without the GUI after saving.
#[test]
fn task34_tail_and_shared_undo_save_restore_both_world_tracks_without_gui() {
    let (model, owners, _ids) = task34_world_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let leases = owners
        .iter()
        .map(super::super::super::routing::RouteLease::new)
        .collect::<Vec<_>>();
    let links = leases
        .iter()
        .map(|lease| {
            let link = Arc::new(super::super::super::routing::EditorLink::default());
            link.bind(std::process::id() as i64, lease.token()).unwrap();
            link
        })
        .collect::<Vec<_>>();
    let mut sinks = Vec::new();
    let mut receivers = Vec::new();
    for index in 0..2 {
        let (reply, rx) = mpsc::channel();
        let (events, _) = mpsc::sync_channel(128);
        sinks.push(UiSink {
            view_id: format!("task34-world-{index}"),
            reply,
            events,
            closed: Arc::new(AtomicBool::new(false)),
        });
        receivers.push(rx);
    }
    let request = |index: usize, id: u64, command: &str, args: Value| {
        editor
            .enqueue(UiRequest {
                id,
                command: command.into(),
                args,
                sink: sinks[index].clone(),
                link: Some(links[index].clone()),
            })
            .unwrap();
        let response = receivers[index]
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        assert_eq!(response["ok"], true, "{response}");
        response["value"].clone()
    };
    let timeline = request(0, 1, "get_timeline_state", json!({}));
    let ta = timeline["tracks"][0]["id"].as_str().unwrap();
    let tb = timeline["tracks"][1]["id"].as_str().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    for track in [ta, tb] {
        loop {
            let frames = request(
                0,
                2,
                "get_param_frames",
                json!({"trackId":track,"param":"pitch","startFrame":0,"frameCount":400,"binary":false}),
            );
            if frames["orig"]
                .as_array()
                .is_some_and(|orig| orig.iter().filter_map(Value::as_f64).any(|p| p > 30.))
            {
                break;
            }
            assert!(Instant::now() < deadline, "WORLD原线未完成: {frames}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    request(
        0,
        3,
        "set_param_frames",
        json!({"trackId":tb,"param":"pitch","startFrame":0,"values":vec![64.;400],"checkpoint":false}),
    );
    request(
        0,
        4,
        "set_param_frames",
        json!({"trackId":ta,"param":"pitch","startFrame":0,"values":vec![60.;400],"checkpoint":true}),
    );
    request(
        1,
        5,
        "set_param_frames",
        json!({"trackId":tb,"param":"pitch","startFrame":0,"values":vec![67.;400],"checkpoint":true}),
    );
    let held = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    editor
        .enqueue(UiRequest {
            id: 6,
            command: "get_timeline_state".into(),
            args: json!({}),
            sink: sinks[1].clone(),
            link: Some(links[1].clone()),
        })
        .unwrap();
    editor.enqueue(UiRequest {id:7,command:"set_param_frames".into(),args:json!({"trackId":tb,"param":"pitch","startFrame":399,"values":[69.],"checkpoint":false}),sink:sinks[1].clone(),link:Some(links[1].clone())}).unwrap();
    sinks[1].closed.store(true, Ordering::Release);
    drop(held);
    let saved = [
        owners[0].encode_state().unwrap(),
        owners[1].encode_state().unwrap(),
    ];
    // "Host not ready" triggers the failure: the case verifies that a failed synthesis must not
    // lose the authority tail stroke (`ready=false` makes `apply_workspace_edits` reject with
    // "host model changed during automatic apply"). Restore `ready` for the later undo/restore
    // assertions.
    document.model_settled.store(false, Ordering::Release);
    let applied = editor.apply(editor.submitted.load(Ordering::Acquire), None);
    document.model_settled.store(true, Ordering::Release);
    assert!(applied.is_err(), "合成必须失败，才能验证尾笔不依赖它");
    assert!(
        authority_curve_has_near(&saved[1], "pitch_edit", 69., 1.5),
        "尾笔必须落进权威"
    );
    assert_eq!(
        editor.history.lock_or_recover().position,
        2,
        "尾笔不新增undo步"
    );
    assert!(editor
        .enqueue(UiRequest {
            id: 8,
            command: "get_ui_settings".into(),
            args: json!({}),
            sink: sinks[1].clone(),
            link: Some(links[1].clone())
        })
        .is_err());
    request(0, 9, "history_step", json!({"delta":-1}));
    let undone = [
        owners[0].encode_state().unwrap(),
        owners[1].encode_state().unwrap(),
    ];
    for (states, b_midi) in [(saved, 67.), (undone, 64.)] {
        let (cold, cold_owners, _cold_ids) = task34_world_fixture();
        let cold_document = cold.session();
        // No editor_session and no GUI command polling: drive the original setState and the real
        // publisher directly.
        cold_document.model_settled.store(false, Ordering::Release);
        for (owner, bytes) in cold_owners.iter().zip(&states) {
            owner.restore_state(bytes).unwrap();
        }
        cold_document.prepare_renderers();
        // 60 s: this waits for the real neural DSP warm-up (HiFiGAN / HNSEP inference in
        // `PreparationQueue`), measured at about 35 s under CPU load; the assertion only means
        // "preparation will finish".
        let deadline = Instant::now() + Duration::from_secs(60);
        for (index, owner) in cold_owners.iter().enumerate() {
            while owner.preparation_state().0 {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                owner.preparation_state().1.is_none(),
                "{:?}",
                owner.preparation_state()
            );
            let mut left = vec![0.; 8820];
            let mut right = vec![0.; 8820];
            let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
            let mut bus = crate::audio_abi::AudioBusBuffers {
                num_channels: 2,
                silence_flags: 0,
                channel_buffers: planes.as_mut_ptr(),
            };
            // SAFETY: both 8820-frame planes; the oracle reads the PCM actually published by
            // background preparation.
            assert!(unsafe {
                owner.snapshots[0].copy_block(
                    22050,
                    44100,
                    &mut crate::audio_abi::output_bus(&mut bus),
                    8820,
                )
            });
            assert!(left.iter().all(|sample| sample.is_finite()));
            assert_eq!(left, right);
            let correlation = |lag: usize| {
                let mut xy = 0.;
                let mut xx = 0.;
                let mut yy = 0.;
                for n in 0..left.len() - lag {
                    let a = left[n] as f64;
                    let b = left[n + lag] as f64;
                    xy += a * b;
                    xx += a * a;
                    yy += b * b;
                }
                xy / (xx * yy).sqrt().max(1e-20)
            };
            let target = 440. * 2_f64.powf(((if index == 0 { 60. } else { b_midi }) - 69.) / 12.);
            let expected_lag = 44100. / target;
            let first = (expected_lag * 0.8) as usize;
            let last = (expected_lag * 1.2) as usize;
            let lag = (first..=last)
                .max_by(|a, b| correlation(*a).total_cmp(&correlation(*b)))
                .unwrap();
            let hz = 44100. / lag as f64;
            eprintln!("Task34 cold track={index} B_midi={b_midi} frequency={hz:.3}Hz target={target:.3}Hz");
            assert!(
                (hz - target).abs() < 8.,
                "cold WORLD pitch mismatch {hz} vs {target}"
            );
            let local: Value =
                crate::state_codec::decode_component_state_json(&owner.encode_state().unwrap());
            assert_eq!(local["edits"]["tracks"].as_array().unwrap().len(), 1);
            assert_eq!(local["edits"]["params"].as_object().unwrap().len(), 1);
            // Since v11 display arrays are no longer archived; authority runs are the only
            // restorable edit truth.
            let root = if index == 0 { "track" } else { "b" };
            let target = if index == 0 { 60. } else { b_midi };
            let runs = local["edits"]["authority"]["roots"][root]["runs"]["pitch_edit"]
                .as_array()
                .unwrap();
            assert!(
                runs.iter().any(|run| {
                    run["values"].as_array().is_some_and(|values| {
                        values
                            .iter()
                            .filter_map(Value::as_f64)
                            .any(|value| (value - target).abs() <= 1.5)
                    })
                }),
                "restored authority must contain pitch {target} for root {root}: {local}"
            );
        }
        cold_document.close();
    }
    // A model change must reject the old actor projection and must not report a curve save as
    // audio already synced.
    document.clear_renderers();
    editor
        .enqueue(UiRequest {
            id: 10,
            command: "get_timeline_state".into(),
            args: json!({}),
            sink: sinks[0].clone(),
            link: Some(links[0].clone()),
        })
        .unwrap();
    // After a model change the last timeline is still published (the established semantics of
    // `ensure_loaded`, see an_observed_change_without_end_editing_keeps_publishing); local
    // curves are not lost.
    let published = receivers[0].recv_timeout(ACTOR_REPLY_TIMEOUT).unwrap();
    assert_eq!(published["ok"], true, "{published}");
    let local = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    assert_eq!(local.params_by_root_track[ta].pitch_edit[100], 60.);
    assert_eq!(local.params_by_root_track[tb].pitch_edit[100], 64.);
    drop(local);
    assert_eq!(editor.state()["pending"], true);
    // Saving must not fail: the host save thread cannot go without state because "the graph is
    // not ready"; save the currently available payload and reconcile on restore.
    assert!(owners[0].encode_state().is_ok(), "图未就绪时保存也必须成功");
    document.close();
}
/// After the last renderer entry is revoked, the actor barrier / empty-range apply / document
/// join do not wait for a renderer that does not exist.
#[test]
fn task34_no_renderer_does_not_retry_or_fall_back_to_the_whole_document() {
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "task34-no-renderer".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let timeline = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    call(
        &editor,
        &sink,
        &rx,
        2,
        "set_param_frames",
        json!({"trackId":timeline["tracks"][0]["id"],"param":"pitch","startFrame":0,"values":[60.],"checkpoint":true}),
    );
    for owner in &owners {
        owner.stop_editor();
    }
    let workspace = document.workspace_timeline().unwrap();
    assert!(workspace.tracks.is_empty());
    assert!(workspace.clips.is_empty());
    let began = Instant::now();
    editor.flush().unwrap();
    document
        .apply_workspace_edits(Arc::new(AtomicBool::new(false)), || true)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while editor.error.lock_or_recover().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(editor
        .error
        .lock_or_recover()
        .as_ref()
        .unwrap()
        .contains("local curves preserved"));
    assert_eq!(
        editor.state()["pending"],
        true,
        "失去全部renderer不能把保存曲线伪报成已渲染"
    );
    assert!(
        !editor.closed.load(Ordering::Acquire),
        "组件入口都撤销也不能误关文档actor"
    );
    document.close();
    assert!(began.elapsed() < Duration::from_secs(3));
    assert!(editor.worker.lock_or_recover().is_none());
}
/// While an old view still holds the actor Arc, document close must still release the analysis
/// projection / history and the persistent authority cache after the join.
#[test]
fn task34_document_close_releases_state_even_when_the_closed_actor_is_retained() {
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "task34-retained-actor".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let timeline = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    call(
        &editor,
        &sink,
        &rx,
        2,
        "set_param_frames",
        json!({"trackId":timeline["tracks"][0]["id"],"param":"pitch","startFrame":0,"values":[60.],"checkpoint":true}),
    );
    let authority = document.edits.clone();
    document.close();
    assert!(editor.worker.lock_or_recover().is_none());
    assert!(editor.analysis_workers.lock_or_recover().is_empty());
    assert!(
        editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clips
            .is_empty(),
        "join后旧actor不得继续持有分析投影"
    );
    assert!(editor.history.lock_or_recover().records.is_empty());
    assert!(editor.peaks.lock_or_recover().is_empty());
    assert!(!editor.loaded.lock_or_recover().initialized);
    assert!(document.track_bindings.lock_or_recover().is_empty());
    assert!(authority.lock_or_recover().params.is_empty());
    assert!(authority.lock_or_recover().tracks.is_empty());
}
#[test]
fn task34_component_stop_revokes_its_views_and_output_before_returning() {
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let leases = owners
        .iter()
        .map(super::super::super::routing::RouteLease::new)
        .collect::<Vec<_>>();
    let mut sinks = Vec::new();
    let mut receivers = Vec::new();
    let mut links = Vec::new();
    for (index, lease) in leases.iter().enumerate() {
        let link = Arc::new(super::super::super::routing::EditorLink::default());
        link.bind(std::process::id() as i64, lease.token()).unwrap();
        let (reply, rx) = mpsc::channel();
        let (events, _) = mpsc::sync_channel(8);
        let sink = UiSink {
            view_id: format!("task34-stop-{index}"),
            reply,
            events,
            closed: Arc::new(AtomicBool::new(false)),
        };
        editor
            .enqueue(UiRequest {
                id: 1,
                command: "get_ui_settings".into(),
                args: json!({}),
                sink: sink.clone(),
                link: Some(link.clone()),
            })
            .unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap()["ok"], true);
        // Wait for the background to drain first: `bind_to_document` queues a prepare_job whose
        // empty snapshot would atomically replace and `reclaim` our manual snapshot below.
        owners[index].await_preparation_idle(std::time::Duration::from_secs(3));
        owners[index].snapshots[0]
            .publish(crate::render::snapshot::PlaybackSnapshot {
                sample_rate: 44100,
                origin_sample: 0,
                left: vec![0.25; 4],
                right: vec![0.5; 4],
                covered: Vec::new(),
                _reservation: None,
            })
            .unwrap();
        sinks.push(sink);
        receivers.push(rx);
        links.push(link);
    }
    owners[0].stop_editor();
    // Join the document worker even on failure, so a RED assertion is not a thread-exit problem.
    let revoked = sinks[0].closed.load(Ordering::Acquire);
    let other_live = !sinks[1].closed.load(Ordering::Acquire);
    let output = owners
        .iter()
        .map(|owner| {
            let mut left = [9.; 4];
            let mut right = [9.; 4];
            let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
            let mut bus = crate::audio_abi::AudioBusBuffers {
                num_channels: 2,
                silence_flags: 0,
                channel_buffers: planes.as_mut_ptr(),
            };
            // SAFETY: both planes have four frames each; observes whether the real published
            // output was revoked.
            unsafe {
                owner.snapshots[0].copy_block(
                    0,
                    44100,
                    &mut crate::audio_abi::output_bus(&mut bus),
                    4,
                )
            }
        })
        .collect::<Vec<_>>();
    assert!(editor
        .enqueue(UiRequest {
            id: 2,
            command: "get_ui_settings".into(),
            args: json!({}),
            sink: sinks[0].clone(),
            link: Some(links[0].clone())
        })
        .is_err());
    editor
        .enqueue(UiRequest {
            id: 3,
            command: "get_ui_settings".into(),
            args: json!({}),
            sink: sinks[1].clone(),
            link: Some(links[1].clone()),
        })
        .unwrap();
    assert_eq!(
        receivers[1].recv_timeout(Duration::from_secs(3)).unwrap()["ok"],
        true
    );
    document.close();
    assert!(revoked, "组件stop必须同步撤销自己的view");
    assert!(other_live, "另一组件view仍有租约");
    assert_eq!(
        output,
        [false, true],
        "组件stop必须撤销自己的输出，不能清除另一renderer"
    );
}
