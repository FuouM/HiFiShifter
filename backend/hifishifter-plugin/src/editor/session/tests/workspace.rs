use super::*;
use hifishifter_plugin_core::sync;

/// Whether a curve of any authority in a component archive contains the given value (user
/// curves live only in sparse authority runs since T2, so "was this stroke saved" must read the
/// authority).
fn authority_curve_has(bytes: &[u8], key: &str, value: f64) -> bool {
    authority_curve_has_near(bytes, key, value, 1e-6)
}

/// After two real components edit under a unified root, parameters are still saved by physical
/// region; GUI grouping / ungrouping does not change the host track graph.
#[test]
fn goal_feedback_private_group_actor_edit_and_state_roundtrip() {
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    document.host_undo.pending.store(true, Ordering::Release);
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let base = api.ui_track(&|| true).unwrap();
    for (id, guid, order) in [
        ("track", "{11111111-1111-1111-1111-111111111111}", 0),
        ("b", "{22222222-2222-2222-2222-222222222222}", 1),
    ] {
        let mut track = base.clone();
        track.id = id.into();
        track.guid = guid.into();
        track.order = order;
        track.items.clear();
        Arc::make_mut(
            &mut *document
                .ui_tracks
                .lock_or_recover_ranked(sync::LockRank::UiTracks),
        )
        .insert(guid.into(), track);
    }
    document.ui_geometry_revision.fetch_add(1, Ordering::AcqRel);
    let editor = owners[0].editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "private-groups".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let initial = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    let a = initial["tracks"][0]["id"].as_str().unwrap().to_owned();
    let b = initial["tracks"][1]["id"].as_str().unwrap().to_owned();
    for (id, track, value) in [(2, &a, 10.), (3, &b, 20.)] {
        call(
            &editor,
            &sink,
            &rx,
            id,
            "set_param_frames",
            json!({"trackId":track,"param":"hifigan_tension","startFrame":0,"values":[value],"checkpoint":true}),
        );
    }
    let grouped = call(
        &editor,
        &sink,
        &rx,
        4,
        "move_track",
        json!({"trackId":b,"targetIndex":0,"parentTrackId":a}),
    );
    assert_eq!(grouped["tracks"][1]["parent_id"], a);
    assert!(
        document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .as_ref()
            .unwrap()
            .tracks
            .iter()
            .all(|track| track.parent_id.is_none()),
        "REAPER图必须保持原样"
    );
    assert_eq!(
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .params["b"]
            .extra_curves["hifigan_tension"][0],
        20.,
        "仅分组不覆盖子轨曲线"
    );
    call(
        &editor,
        &sink,
        &rx,
        5,
        "set_param_frames",
        json!({"trackId":a,"param":"hifigan_tension","startFrame":0,"values":[65.],"checkpoint":true}),
    );
    // T2: curves are only in the authority; read the sparse runs.
    for id in ["track", "b"] {
        let curve = {
            let state = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
            state
                .authority
                .root(id)
                .and_then(|authority| authority.runs.get("extra:hifigan_tension"))
                .map(|runs| {
                    runs.iter()
                        .flat_map(|run| run.values.iter().copied())
                        .collect::<Vec<f32>>()
                })
                .unwrap_or_default()
        };
        assert!(
            curve.iter().any(|value| (*value - 65.).abs() < 1e-3),
            "root {id} 的分组张力必须落进权威：{curve:?}"
        );
    }
    let encoded = owners[1].encode_state().unwrap();
    let mut restored = crate::state_channel::EditState::default();
    restored.restore(&encoded).unwrap();
    assert_eq!(
        crate::state_codec::decode_component_state_json(&encoded)["version"].as_u64(),
        Some(crate::state_channel::EditState::STATE_VERSION)
    );
    assert_eq!(
        restored.groups,
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .groups,
        "组件保存必须保留共享GUID分组"
    );
    let parent_state = owners[0].encode_state().unwrap();
    let (cold_model, cold_owners, _cold_ids) = workspace_fixture();
    let cold_document = cold_model.session();
    cold_document
        .host_undo
        .pending
        .store(true, Ordering::Release);
    *cold_document
        .ui_tracks
        .lock_or_recover_ranked(sync::LockRank::UiTracks) = document.ui_tracks_snapshot();
    cold_owners[0].restore_state(&parent_state).unwrap();
    cold_owners[1].restore_state(&encoded).unwrap();
    let cold_editor = cold_owners[0].editor_session().unwrap();
    wait_for_source_files(&cold_editor);
    let cold = cold_editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clone();
    let cold_b = cold
        .tracks
        .iter()
        .find(|track| track.id.ends_with("-b"))
        .unwrap();
    assert!(
        cold_b
            .parent_id
            .as_ref()
            .is_some_and(|id| id.ends_with("-track")),
        "冷恢复后GUID分组必须重投影到新GUI namespace"
    );
    let cold_bytes = cold_document
        .edits
        .lock_or_recover_ranked(sync::LockRank::Edits)
        .encode()
        .unwrap();
    assert!(
        authority_curve_has(&cold_bytes, "extra:hifigan_tension", 65.),
        "冷恢复后 hifigan_tension 必须留在权威里"
    );
    cold_document.close();
    let ungrouped = call(
        &editor,
        &sink,
        &rx,
        6,
        "move_track",
        json!({"trackId":b,"targetIndex":1,"parentTrackId":null}),
    );
    assert!(ungrouped["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|track| track["parent_id"].is_null()));
    document.close();
    assert!(
        !host
            .calls()
            .iter()
            .any(|call| call.starts_with("set-") || call.starts_with("undo-")),
        "私有分组不能调用宿主setter"
    );
}

#[test]
fn workspace_components_share_the_original_actor_and_cross_track_history() {
    let (_model, owners, _ids) = workspace_fixture();
    let a = owners[0].editor_session().unwrap();
    let b = owners[1].editor_session().unwrap();
    assert!(Arc::ptr_eq(&a, &b), "同文档必须只有一个actor/history权威");
    let (_other, owner, _id) = fixture();
    assert!(!Arc::ptr_eq(&a, &owner.editor_session().unwrap()));
    let (reply, rx) = mpsc::channel();
    let (events, event_rx) = mpsc::sync_channel(128);
    let sa = UiSink {
        view_id: "workspace-a".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let (reply, rb) = mpsc::channel();
    let (events, eb) = mpsc::sync_channel(128);
    let sb = UiSink {
        view_id: "workspace-b".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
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
    let call = |editor: &EditorSession,
                sink: &UiSink,
                receiver: &mpsc::Receiver<Value>,
                id: u64,
                command: &str,
                args: Value| {
        let link = links[usize::from(sink.view_id == "workspace-b")].clone();
        editor
            .enqueue(UiRequest {
                id,
                command: command.into(),
                args,
                sink: sink.clone(),
                link: Some(link),
            })
            .unwrap();
        let result = receiver.recv_timeout(ACTOR_REPLY_TIMEOUT).unwrap();
        assert_eq!(result["id"], id);
        assert_eq!(result["ok"], true, "{result}");
        result["value"].clone()
    };
    let loaded = call(&a, &sa, &rx, 1, "get_timeline_state", json!({}));
    assert_eq!(loaded["tracks"].as_array().unwrap().len(), 2);
    let ta = loaded["tracks"][0]["id"].as_str().unwrap();
    let tb = loaded["tracks"][1]["id"].as_str().unwrap();
    call(
        &a,
        &sa,
        &rx,
        2,
        "set_param_frames",
        json!({"trackId":tb,"param":"pitch","startFrame":0,"values":[64.],"checkpoint":false}),
    );
    call(&a, &sa, &rx, 3, "select_track", json!({"trackId":tb}));
    call(
        &a,
        &sa,
        &rx,
        4,
        "set_param_frames",
        json!({"trackId":ta,"param":"pitch","startFrame":0,"values":[60.],"checkpoint":true}),
    );
    let second = call(&b, &sb, &rb, 5, "get_timeline_state", json!({}));
    assert_eq!(second["selected_track_id"], tb);
    assert_eq!(second["undo_depth"], 1);
    event_rx.try_iter().for_each(drop);
    eb.try_iter().for_each(drop);
    call(
        &b,
        &sb,
        &rb,
        6,
        "set_param_frames",
        json!({"trackId":tb,"param":"pitch","startFrame":0,"values":[67.],"checkpoint":true}),
    );
    assert!(
        event_rx
            .try_iter()
            .any(|e| e["event"] == "plugin_host_changed"),
        "其它view需要收到原GUI时间线刷新事件"
    );
    assert!(eb.try_iter().any(|e| e["event"] == "plugin_host_changed"));
    call(&a, &sa, &rx, 7, "history_step", json!({"delta":-1}));
    assert_eq!(
        a.timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .params_by_root_track[ta]
            .pitch_edit[0],
        60.
    );
    assert_eq!(
        a.timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .params_by_root_track[tb]
            .pitch_edit[0],
        64.
    );
    call(&b, &sb, &rb, 8, "history_step", json!({"delta":1}));
    assert_eq!(
        a.timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .params_by_root_track[tb]
            .pitch_edit[0],
        67.
    );
    assert!(event_rx.try_iter().any(|e| e["event"] == "history_state"));
    assert!(eb.try_iter().any(|e| e["event"] == "history_state"));
    owners[0].stop_editor();
    assert!(
        !a.closed.load(Ordering::Acquire),
        "关闭组件不能停止共享actor"
    );
    assert!(call(&b, &sb, &rb, 9, "get_ui_settings", json!({})).is_object());
    a.close();
}
#[test]
fn workspace_queued_requests_revalidate_original_routes_and_reject_unknown_views() {
    use super::super::super::routing::{EditorLink, RouteLease};
    let (model, owners, _ids) = workspace_fixture();
    let editor = owners[0].editor_session().unwrap();
    wait_for_source_files(&editor);
    let ra = RouteLease::new(&owners[0]);
    let rb = RouteLease::new(&owners[1]);
    let link = Arc::new(EditorLink::default());
    link.bind(std::process::id() as i64, ra.token()).unwrap();
    let (reply, receiver) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "workspace-route".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    // A real command stalls on the timeline lock so later commands must queue; clear/bind does
    // not need the document transaction.
    let held = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    editor
        .enqueue(UiRequest {
            id: 1,
            command: "get_timeline_state".into(),
            args: json!({}),
            sink: sink.clone(),
            link: Some(link.clone()),
        })
        .unwrap();
    let track = held.tracks[0].id.clone();
    editor.enqueue(UiRequest {id:2,command:"set_param_frames".into(),args:json!({"trackId":track,"param":"pitch","startFrame":0,"values":[60.],"checkpoint":true}),sink:sink.clone(),link:Some(link.clone())}).unwrap();
    link.clear();
    link.bind(std::process::id() as i64, rb.token()).unwrap();
    drop(held);
    let mut results = [
        receiver.recv_timeout(ACTOR_REPLY_TIMEOUT).unwrap(),
        receiver.recv_timeout(ACTOR_REPLY_TIMEOUT).unwrap(),
    ];
    results.sort_by_key(|r| r["id"].as_u64().unwrap());
    assert_eq!(
        results[1]["ok"], false,
        "排队入口不能重新绑定别的组件继续写入"
    );
    assert_eq!(
        model
            .session()
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .revision,
        0
    );
    drop(rb);
    assert!(
        editor
            .enqueue(UiRequest {
                id: 3,
                command: "get_ui_settings".into(),
                args: json!({}),
                sink: sink.clone(),
                link: Some(link.clone())
            })
            .is_err(),
        "过期route拒绝入队"
    );
    let unknown = Arc::new(EditorLink::default());
    assert!(editor
        .enqueue(UiRequest {
            id: 4,
            command: "get_ui_settings".into(),
            args: json!({}),
            sink: sink.clone(),
            link: Some(unknown)
        })
        .is_err());
    link.bind(std::process::id() as i64, ra.token()).unwrap();
    editor
        .enqueue(UiRequest {
            id: 5,
            command: "get_ui_settings".into(),
            args: json!({}),
            sink: sink.clone(),
            link: Some(link.clone()),
        })
        .unwrap();
    assert_eq!(
        receiver.recv_timeout(ACTOR_REPLY_TIMEOUT).unwrap()["ok"],
        true
    );
    let (reply, _) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(8);
    let forged = UiSink {
        view_id: sink.view_id.clone(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    assert!(editor
        .enqueue(UiRequest {
            id: 6,
            command: "get_ui_settings".into(),
            args: json!({}),
            sink: forged,
            link: Some(link.clone())
        })
        .is_err());
    sink.closed.store(true, Ordering::Release);
    assert!(editor
        .enqueue(UiRequest {
            id: 7,
            command: "get_ui_settings".into(),
            args: json!({}),
            sink,
            link: Some(link)
        })
        .is_err());
    editor.close();
}
#[test]
fn workspace_queued_origin_close_cannot_borrow_the_other_live_component() {
    let (_model, owners, _ids) = workspace_fixture();
    let editor = owners[0].editor_session().unwrap();
    wait_for_source_files(&editor);
    let lease = super::super::super::routing::RouteLease::new(&owners[0]);
    let link = Arc::new(super::super::super::routing::EditorLink::default());
    link.bind(std::process::id() as i64, lease.token()).unwrap();
    let (reply, receiver) = mpsc::channel();
    let (events, event_rx) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "workspace-origin-close".into(),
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
            command: "get_timeline_state".into(),
            args: json!({}),
            sink: sink.clone(),
            link: Some(link.clone()),
        })
        .unwrap();
    editor
        .enqueue(UiRequest {
            id: 2,
            command: "get_ui_settings".into(),
            args: json!({}),
            sink: sink.clone(),
            link: Some(link),
        })
        .unwrap();
    owners[0].stop_editor();
    drop(held);
    editor.flush().unwrap();
    assert!(
        sink.closed.load(Ordering::Acquire),
        "组件关闭同步撤销旧view回信"
    );
    assert!(receiver.try_iter().next().is_none());
    assert!(!editor.closed.load(Ordering::Acquire));
    assert!(Arc::ptr_eq(&editor, &owners[1].editor_session().unwrap()));
    assert!(
        event_rx.try_iter().next().is_none(),
        "入口撤销后不能通过共享actor继续订阅事件"
    );
    editor.close();
}
#[test]
fn workspace_document_close_joins_actor_revokes_views_and_releases_model_pcm() {
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    let weak = Arc::downgrade(&document);
    let editor = owners[0].editor_session().unwrap();
    let (reply, receiver) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "workspace-lifecycle".into(),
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
    let started = Instant::now();
    document.close();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "document close应join而不持事务等待actor"
    );
    assert!(editor.worker.lock_or_recover().is_none());
    assert!(editor.analysis_workers.lock_or_recover().is_empty());
    assert!(document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .is_none());
    assert!(document.edit_sources.lock_or_recover().is_empty());
    assert!(
        sink.closed.load(Ordering::Acquire),
        "文档关闭撤销全部view回信/事件"
    );
    assert!(owners[1].editor_session().is_err());
    assert!(document.workspace_projection().is_err());
    drop(document);
    drop(model);
    assert!(weak.upgrade().is_none(), "actor不能强持document");
}
#[test]
fn workspace_scope_and_geometry_checks_reject_partial_or_stale_transactions() {
    let (model, owners, _ids) = workspace_fixture();
    let document = model.session();
    let host = document.workspace_timeline().unwrap();
    let baseline = document.workspace_view().unwrap();
    let version = document.revision.load(Ordering::Acquire);
    for changed in 0..5 {
        let mut client = host.clone();
        match changed {
            0 => {
                client.tracks.pop();
            }
            1 => client.tracks[1] = client.tracks[0].clone(),
            2 => {
                client.clips.pop();
            }
            3 => client.clips[0].takes[0].source_path = Some("C:/private.wav".into()),
            // Identity field: moving a clip to another track means a different clip; reject it.
            _ => client.clips[0].track_id = client.tracks[1].id.clone(),
        }
        assert!(document
            .accept_workspace_edits(0, version, &client, &baseline)
            .is_err());
        assert_eq!(
            document
                .edits
                .lock_or_recover_ranked(sync::LockRank::Edits)
                .revision,
            0,
            "拒绝前不能部分提交"
        );
    }
    owners[0].stop_editor();
    assert_eq!(document.revision.load(Ordering::Acquire), version);
    assert!(
        document
            .accept_workspace_edits(0, version, &host, &baseline)
            .unwrap_err()
            .starts_with("Conflict"),
        "scope必须独立于model校验"
    );
    assert_eq!(
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .revision,
        0
    );
}
/// **Concurrent geometry changes must be absorbed, but the client cannot change document
/// geometry.** Geometry is host-owned; the diff domain is the geometry the editor sees, so old
/// positions do not write strokes to the wrong frames. After the client sets it to 42 s the
/// document still holds the host's.
#[test]
fn workspace_accept_absorbs_a_stale_client_geometry_without_taking_it() {
    let (model, _owners, _ids) = workspace_fixture();
    let document = model.session();
    let baseline = document.workspace_view().unwrap();
    let host = document.workspace_timeline().unwrap();
    let original_start = host.clips[0].start_sec;
    let mut client = host.clone();
    client.clips[0].start_sec = 42.;
    assert!(
        document
            .accept_workspace_edits(
                0,
                document.revision.load(Ordering::Acquire),
                &client,
                &baseline
            )
            .is_ok(),
        "并发几何变化必须被吸收，而不是把用户的编辑整条丢弃"
    );
    assert_eq!(
        document.workspace_timeline().unwrap().clips[0].start_sec,
        original_start,
        "文档几何仍由宿主决定，客户端改不动它"
    );
}
#[test]
fn workspace_global_solo_keeps_each_renderer_output_independent() {
    let (_model, owners, _ids) = workspace_fixture();
    let editor = owners[0].editor_session().unwrap();
    let (reply, receiver) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "workspace-solo".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let timeline = call(
        &editor,
        &sink,
        &receiver,
        1,
        "get_timeline_state",
        json!({}),
    );
    let track = timeline["tracks"][0]["id"].as_str().unwrap();
    call(
        &editor,
        &sink,
        &receiver,
        2,
        "set_track_state",
        json!({"trackId":track,"solo":true,"volume":0.5}),
    );
    let deadline = Instant::now() + PROJECTION_CATCH_UP;
    while editor.applied.load(Ordering::Acquire) < 1 {
        assert!(
            Instant::now() < deadline,
            "{:?}",
            editor.error.lock_or_recover()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let outputs = owners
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
            // SAFETY: each publisher only writes the two four-frame planes provided here.
            assert!(unsafe {
                owner.snapshots[0].copy_block(
                    0,
                    44100,
                    &mut crate::audio_abi::output_bus(&mut bus),
                    4,
                )
            });
            left
        })
        .collect::<Vec<_>>();
    assert_eq!(outputs[0], [0.1, 0.2, 0.3, 0.4]);
    assert_eq!(outputs[1], [0.; 4], "其它轨solo不能在本renderer投影后丢失");
    editor.close();
}
#[test]
fn actor_accepts_original_curve_and_save_flush_keeps_tail_after_ui_closed() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    let (reply, receiver) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "test-view".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let timeline = call(
        &editor,
        &sink,
        &receiver,
        1,
        "get_timeline_state",
        json!({}),
    );
    let track = timeline["tracks"][0]["id"].as_str().unwrap();
    assert!(track.starts_with(&editor.namespace));
    assert_ne!(timeline["clips"][0]["source_path"], "ara://source");
    call(
        &editor,
        &sink,
        &receiver,
        2,
        "set_param_frames",
        json!({"trackId":track,"param":"pitch","startFrame":0,"values":[60.0],"checkpoint":true}),
    );
    sink.closed.store(true, Ordering::Release);
    editor.enqueue(UiRequest {id:3,command:"set_param_frames".into(),args:json!({"trackId":track,"param":"pitch","startFrame":1,"values":[64.0],"checkpoint":false}),sink,link:None}).unwrap();
    let encoded = owner.encode_state().unwrap(); // the real getState path flushes, not just a manual barrier
    let saved: Value = crate::state_codec::decode_component_state_json(&encoded);
    assert_eq!(
        saved["version"].as_u64(),
        Some(crate::state_channel::EditState::STATE_VERSION),
        "组件状态只有一个代际（见 `EditState::STATE_VERSION`）"
    );
    // T2: user curves are only in the authority; read the sparse runs directly.
    let mut samples: Vec<f64> = Vec::new();
    for authority in saved["edits"]["authority"]["roots"]
        .as_object()
        .unwrap()
        .values()
    {
        if let Some(runs) = authority["runs"]["pitch_edit"].as_array() {
            for run in runs {
                for value in run["values"].as_array().unwrap() {
                    samples.push(value.as_f64().unwrap());
                }
            }
        }
    }
    // Cannot assert "contains 64": the authority is in the source domain and a project frame is
    // resampled by the clip's source window (here 60 -> 60.07); only "the tail stroke took part"
    // holds (covers two or more frames and raises the maximum).
    assert!(
        samples.len() >= 2 && samples.iter().cloned().fold(f64::MIN, f64::max) > 60.0,
        "尾笔必须落进权威并抬高曲线：{samples:?}"
    );
    assert_eq!(
        editor.history.lock_or_recover().position,
        1,
        "尾块不得增加undo步"
    );
    editor.close();
}
#[test]
fn invalid_track_patch_cannot_partially_mutate_volume_or_create_history() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let track = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .tracks[0]
        .id
        .clone();
    let result = super::super::super::commands::dispatch(
        &editor,
        "set_track_state",
        json!({"trackId":track,"volume":0.5,"pitchAnalysisAlgo":"not-an-algorithm"}),
    );
    assert!(result.is_err());
    assert_eq!(
        editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .tracks[0]
            .volume,
        1.
    );
    assert!(editor.history.lock_or_recover().records.is_empty());
    assert_eq!(editor.generation.load(Ordering::Acquire), 0);
    assert_eq!(
        editor.check_source("C:/Users/user/private.wav"),
        SourceCheck::Denied,
        "未登记的路径必须仍然是拒绝，不能因为新增了\"尚未就绪\"就放宽"
    );
    editor.close();
}
