use super::*;
use hifishifter_plugin_core::sync;

/// **Diagnostic**: material length vs. time from "draw a line" to "output is the processed
/// result". It answers whether `ANALYSIS_PENDING_CEILING` (60 s) is reasonable: measured at
/// 48 kHz including the first ONNX session load, 2 s of material takes about 9.9 s, 10 s about
/// 5.3 s and 30 s about 5.7 s, nearly all one-time model loading. Ignored by default (a real
/// analysis + synthesis takes tens of seconds).
#[test]
#[ignore]
fn measure_convergence_against_material_length() {
    for seconds in [2_u32, 10, 30] {
        let owner = Arc::new(ExtensionOwner::default());
        owner.set_setup_sample_rate(48_000.0);
        owner.note_binding_window_closed_without_ara();
        let capture = owner.capture();
        capture.note_project_rate(48_000.0);
        capture.start().unwrap();
        let frames = 48_000_usize;
        let samples: &'static [f32] = Box::leak(vec![0.4_f32; frames].into_boxed_slice());
        for index in 0..i64::from(seconds) {
            capture.on_block(hifishifter_capture::recorder::InputBlock {
                start: index * frames as i64,
                frames,
                sample_rate: 48_000.0,
                planes: [Some(samples), Some(samples)],
                playing: true,
            });
        }
        capture.stop().unwrap();
        let session = owner.editor_session().unwrap();
        session.ensure_loaded(true).unwrap();
        let root = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .params_by_root_track
            .keys()
            .next()
            .unwrap()
            .clone();
        let (reply, reply_rx) = mpsc::channel();
        let (events, _events_rx) = mpsc::sync_channel(4096);
        session
            .enqueue(UiRequest {
                id: 1,
                command: "set_param_frames".into(),
                args: json!({
                    "trackId": root,
                    "param": "pitch",
                    "startFrame": 0,
                    "values": vec![7.0_f32; 16],
                    "checkpoint": true,
                }),
                sink: UiSink {
                    view_id: "measure".into(),
                    reply,
                    events,
                    closed: Arc::new(AtomicBool::new(false)),
                },
                link: None,
            })
            .unwrap();
        let _ = reply_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let started = Instant::now();
        let deadline = Instant::now() + Duration::from_secs(600);
        while Instant::now() < deadline && session.state()["pending"] == true {
            std::thread::sleep(Duration::from_millis(100));
        }
        println!(
            "MEASURE seconds={seconds} pending={} elapsed={:?}",
            session.state()["pending"],
            started.elapsed()
        );
        session.close();
    }
}

/// **After drawing a parameter line, playback must really hear the processed result, converged
/// by the actor itself.** Three steps can each fail silently (analysis gate, version gate,
/// output arbitration), and auto-apply retries all happen in the actor loop, so only one real
/// command is posted and everything else is left to the actor.
#[test]
fn a_drawn_curve_reaches_the_processed_output() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session.ensure_loaded(true).unwrap();
        let root = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .params_by_root_track
            .keys()
            .next()
            .unwrap()
            .clone();
        assert!(owner.capture().has_material(), "夹具必须真的录到了素材");
        // The same path as the frontend: queue, actor dispatch, `params::set_param_frames`.
        let (reply, reply_rx) = mpsc::channel();
        let (events, _events_rx) = mpsc::sync_channel(4096);
        session
            .enqueue(UiRequest {
                id: 1,
                command: "set_param_frames".into(),
                args: json!({
                    "trackId": root,
                    "param": "pitch",
                    "startFrame": 0,
                    "values": vec![7.0_f32; 16],
                    "checkpoint": true,
                }),
                sink: UiSink {
                    view_id: "curve-test".into(),
                    reply,
                    events,
                    closed: Arc::new(AtomicBool::new(false)),
                },
                link: None,
            })
            .unwrap();
        let reply = reply_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("画线命令必须有回信");
        assert_eq!(reply["ok"], true, "画一条音高线必须成功：{reply}");
        // Do nothing now; wait for the actor to converge by itself.
        let deadline = Instant::now() + Duration::from_secs(180);
        while Instant::now() < deadline
            && (session.state()["pending"] == true
                || owner.capture_output() != crate::render::extension::CaptureOutput::Processed)
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            owner.capture_output(),
            crate::render::extension::CaptureOutput::Processed,
            "画完参数线之后必须听到处理结果，而不是直通/原始磁带"
        );
        assert_eq!(
            session.state()["pending"],
            false,
            "状态栏必须收敛到「已应用」，而不是永远停在「正在自动应用」：{}",
            session.state()
        );
    }));
    session.close();
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

/// **A curve change that only publishes (without marking dirty) must also advance the render
/// version**: `convert_mix_param` publishes without `mark_dirty`, and a gate that only knew the
/// edit generation would skip the render ("drawn parameter line has no effect").
#[test]
fn a_published_timeline_change_advances_the_render_version_without_marking_dirty() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().unwrap();
    session.ensure_loaded(true).unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let before = owner.capture_render_input(true).unwrap().unwrap().1;
        // Simulate the end of `convert_mix_param`: publish without marking dirty.
        let snapshot = session
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone();
        session.publish_timeline(snapshot);
        assert_ne!(
            owner.capture_render_input(true).unwrap().unwrap().1,
            before,
            "发布过的时间线必须推进渲染版本，否则这类改动会被版本闸静默跳过"
        );
    }));
    session.close();
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

/// **A reload must not take the "user edit" ticket.** `request_reload` used to bump `submitted`
/// while `processed` is only paid by `Job::Request` with `mutates_audio`, so `processed <
/// submitted` held forever, the actor spun every 1 ms and `start_render` was never reached (the
/// user always heard pass-through).
#[test]
fn a_reload_does_not_consume_the_edit_ticket() {
    // A session without material: this case only pins the ticket ledger and must not pay for a
    // real synthesis (model loading can take minutes in debug); an empty timeline walks the same
    // `request_reload` path.
    let owner = Arc::new(ExtensionOwner::default());
    owner.set_setup_sample_rate(48_000.0);
    owner.note_binding_window_closed_without_ara();
    let session = owner.editor_session().unwrap();
    let submitted = session.submitted.load(Ordering::Acquire);
    let processed = session.processed.load(Ordering::Acquire);
    session.request_reload();
    assert_eq!(
        session.submitted.load(Ordering::Acquire),
        submitted,
        "重载不是用户编辑，不得推进票据"
    );
    assert_eq!(
        session.processed.load(Ordering::Acquire),
        processed,
        "重载也不得伪造一次『已处理』"
    );
    assert!(
        session.processed.load(Ordering::Acquire) >= session.submitted.load(Ordering::Acquire),
        "票据必须保持可兑付；否则 actor 永远停在『还有未处理变更』那一支，\
         渲染调度永远走不到（用户报障：永远只听到直通）"
    );
    // The dedicated wake must reach the actor and the reload flag must eventually be consumed.
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && session.reload_requested.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !session.reload_requested.load(Ordering::Acquire),
        "actor 必须在唤醒后消费重载标志"
    );
    session.close();
}

/// **Regression: an assembly publish must not make the already published fades flash back to 0.**
/// Field shape: dragging an item in REAPER ARA makes `unbound` toggle (about 4.5 times per
/// second), each a full assembly publish that moves `document.revision` and invalidates
/// `cached_geometry`, so `ui_fade_projection` covered no clip and the old code overlaid that
/// empty timeline whole. Pins the combination of two fixes (assembly drops fades, flash-back
/// happens when an empty projection is treated as a 0 projection); either missing turns it red.
#[test]
fn an_assembly_publish_never_flashes_the_gui_fades_to_zero() {
    let (model, owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    unsafe {
        owners[0].bind_host_adapter(host.context());
    }
    // Inventory: one track, one item. `present_host_inventory` is the only writer of GUI fades
    // on the non-ARA side and reads this `UiItem.geometry`.
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.items.truncate(1);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    document.ui_geometry_revision.fetch_add(1, Ordering::AcqRel);
    // Make assembly really run: the fixture timeline already has a clip and the assembler only
    // overrides it after the ARA model was delivered.
    document.ara_model_seen.store(true, Ordering::Release);
    document.note_assembly_input_changed();
    // Retry: `flush_pending_assembly` leaves the mark for the next tick when it cannot get the
    // transaction; wait for eventual publication instead of judging "no lock this beat" as
    // "no output".
    let deadline = Instant::now() + PROJECTION_CATCH_UP;
    loop {
        document.flush_pending_assembly();
        let ready = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .as_ref()
            .is_some_and(|timeline| {
                timeline
                    .clips
                    .iter()
                    .any(|clip| clip.id.starts_with("ara-item-"))
            });
        if ready || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // The value the old code overlaid: assembly output fades are always 0 (`ItemRow` has no such
    // fields) and the old code overlaid the whole workspace timeline.
    {
        let timeline = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let timeline = timeline.as_ref().expect("装配必须发布一份时间线");
        let zeroed = timeline
            .clips
            .iter()
            .filter(|clip| clip.id.starts_with("ara-item-"))
            .collect::<Vec<_>>();
        assert!(!zeroed.is_empty(), "装配必须为清单里的 item 产出一条 clip");
        for clip in zeroed {
            assert_eq!(
                clip.fade_in_sec, 0.0,
                "装配产物的淡变是「没有观测」，不是观测到 0"
            );
        }
    }
    let editor = owners[0].editor_session().unwrap();
    let read = |editor: &EditorSession| {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        timeline
            .clips
            .iter()
            .map(|clip| {
                (
                    clip.fade_in_sec,
                    clip.fade_out_sec,
                    clip.auto_fade_in_sec,
                    clip.auto_fade_out_sec,
                    clip.snap_offset_sec,
                )
            })
            .collect::<Vec<_>>()
    };
    editor.refresh_ui_geometry(&document, false);
    let published = read(&editor);
    assert!(
        published
            .iter()
            .any(|(fade_in, _, _, _, _)| (*fade_in - 0.2).abs() < 1e-9),
        "夹具必须先有宿主淡变，否则这条用例什么也没证明：{published:?}"
    );

    // One assembly publish: the `cached_geometry` criterion is `cached.model == document.revision`.
    document.revision.fetch_add(1, Ordering::AcqRel);
    document.note_presentation_changed();
    assert_eq!(
        document.ui_fade_projection().unwrap().covered(),
        0,
        "缓存失效的那一轮，宿主几何一条都说不出 —— 这正是闪回发生的窗口"
    );
    editor.refresh_ui_geometry(&document, false);

    let after = read(&editor);
    assert_eq!(
        after, published,
        "宿主几何这一轮一条都说不出时，界面必须保持已经发布的值"
    );
    editor.close();
}
