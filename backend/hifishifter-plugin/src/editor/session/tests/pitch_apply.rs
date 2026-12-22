use super::*;
use hifishifter_plugin_core::sync;

/// After the same ARA source ID is swapped for a different PCM, the original line rebuilds from
/// 57 to 69 and the target 60 is kept; analysis is not driven by reading the original line.
#[test]
fn same_host_source_identity_changed_pcm_invalidates_original_pitch_without_reload() {
    let (mut model, owners, _ids) = task34_world_fixture();
    let document = model.session();
    let editor = owners[0].editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "same-uri-change".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let loaded = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    let root = loaded["tracks"][0]["id"].as_str().unwrap();
    let wait = |predicate: &dyn Fn() -> bool| {
        let began = Instant::now();
        while !predicate() {
            assert!(
                began.elapsed() < Duration::from_secs(25),
                "{:?}",
                editor.state()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&|| {
        editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .params_by_root_track
            .get(root)
            .is_some_and(|params| params.pitch_orig_key.is_some())
    });
    let old_path = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline)
        .clips[0]
        .source_path()
        .clone()
        .unwrap();
    assert!(
        (editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .params_by_root_track[root]
            .pitch_orig[100]
            - 57.)
            .abs()
            < 1.
    );
    call(
        &editor,
        &sink,
        &rx,
        2,
        "set_param_frames",
        json!({"trackId":root,"param":"pitch","startFrame":0,"values":vec![60.;400],"checkpoint":true}),
    );
    wait(&|| editor.applied.load(Ordering::Acquire) >= 1);
    let samples = (0..88200)
        .map(|n| {
            let phase = 2. * std::f64::consts::PI * 440. * n as f64 / 44100.;
            (1..=16)
                .map(|harmonic| (phase * harmonic as f64).sin() * 0.2 / harmonic as f64)
                .sum::<f64>() as f32
        })
        .collect();
    {
        let _transaction = document
            .transaction
            .lock_or_recover_named(sync::DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
        let pcm = Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 44100,
            planes: vec![samples],
            version: 1,
            _reservation: None,
        });
        document
            .edit_sources
            .lock_or_recover()
            .insert("ara://source".into(), pcm.clone());
        document
            .sources
            .lock_or_recover()
            .insert("ara://source".into(), pcm);
        document.revision.fetch_add(1, Ordering::AcqRel);
        document.render_epoch.fetch_add(1, Ordering::AcqRel);
    }
    // The publisher must declare the content generation (see `ClipContentIdentity`); do it
    // outside the transaction: it takes the region table lock, and taking it while holding the
    // document transaction would make "transaction -> region_rows" a mutual wait.
    assert!(
        model.note_source_content_changed("ara://source"),
        "the fixture publishes this source"
    );
    wait(&|| {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        timeline
            .params_by_root_track
            .get(root)
            .is_some_and(|params| {
                params.pitch_orig_key.is_some()
                    && params
                        .pitch_orig
                        .get(100)
                        .is_some_and(|note| (*note - 69.).abs() < 1.)
            })
    });
    wait(&|| {
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .params
            .get("track")
            .is_some_and(|params| {
                params
                    .pitch_orig
                    .get(100)
                    .is_some_and(|note| (*note - 69.).abs() < 1.)
            })
    });
    let timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    assert_ne!(
        timeline.clips[0].source_path().as_deref(),
        Some(old_path.as_str())
    );
    assert_eq!(timeline.params_by_root_track[root].pitch_edit[100], 60.);
    drop(timeline);
    document.close();
}
/// The real actor's automatic scheduling consumes fast writes/undo/redo; no manual render
/// function stands in for automatic apply.
#[test]
fn automatic_audio_uses_latest_edit_and_follows_undo_redo_without_ui() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    let (reply, receiver) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "audio-view".into(),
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
        json!({"trackId":track,"volume":0.25}),
    );
    call(
        &editor,
        &sink,
        &receiver,
        3,
        "set_track_state",
        json!({"trackId":track,"volume":0.5}),
    );
    let wait = |expected: u64| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while editor.applied.load(Ordering::Acquire) < expected {
            assert!(
                Instant::now() < deadline,
                "automatic apply failed: {:?}",
                editor.error.lock_or_recover()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let output = || {
        let mut left = [9_f32; 4];
        let mut right = [9_f32; 4];
        let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut bus = crate::audio_abi::AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: planes.as_mut_ptr(),
        };
        // SAFETY: both four-frame writable planes fully cover copy_block; owner and snapshot
        // are alive.
        assert!(unsafe {
            owner.snapshots[0].copy_block(0, 44100, &mut crate::audio_abi::output_bus(&mut bus), 4)
        });
        (left, right)
    };
    wait(2);
    for plane in [output().0, output().1] {
        for (actual, want) in plane.into_iter().zip([0.1, 0.2, 0.3, 0.4]) {
            assert!((actual - want).abs() < 1e-6);
        }
    }
    call(
        &editor,
        &sink,
        &receiver,
        4,
        "history_step",
        json!({"delta":-1}),
    );
    wait(3);
    for (actual, want) in output().0.into_iter().zip([0.1, 0.2, 0.3, 0.4]) {
        assert!((actual - want).abs() < 1e-6);
    }
    call(
        &editor,
        &sink,
        &receiver,
        5,
        "history_step",
        json!({"delta":1}),
    );
    wait(4);
    for (actual, want) in output().0.into_iter().zip([0.1, 0.2, 0.3, 0.4]) {
        assert!((actual - want).abs() < 1e-6);
    }
    sink.closed.store(true, Ordering::Release);
    editor
        .enqueue(UiRequest {
            id: 6,
            command: "set_track_state".into(),
            args: json!({"trackId":track,"muted":true}),
            sink,
            link: None,
        })
        .unwrap();
    wait(5);
    assert_eq!(
        output().0,
        [0.; 4],
        "关UI取消响应，不能取消已排参数或后台供音"
    );
    editor.close();
}
/// The WORLD automatic job really changes pitch; frequency is estimated independently by
/// autocorrelation of the output PCM, not from the parameter analysis result.
#[test]
fn automatic_world_pitch_changes_real_pcm_without_manual_submit() {
    world_pitch_case(true);
}
/// A stroke before analysis must also converge automatically, without the GUI repeatedly
/// requesting get_param_frames to supply tuned audio.
#[test]
fn early_pitch_waits_for_analysis_and_applies_without_ui_polling() {
    world_pitch_case(false);
}
fn world_pitch_case(wait_for_analysis: bool) {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    {
        let mut known = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let timeline = known.as_mut().unwrap();
        timeline.project_sec = 2.;
        timeline.tracks[0].compose_enabled = true;
        timeline.tracks[0].pitch_analysis_algo = PitchAnalysisAlgo::WorldDll;
        timeline.clips[0].length_sec = 2.;
        timeline.clips[0].takes[0].source_end_sec = 2.;
        timeline.clips[0].normalize_takes();
    }
    for region in document.regions.lock_or_recover().values_mut() {
        region.duration_in_modification_time = 2.;
        region.duration_in_playback_time = 2.;
    }
    let samples: Vec<f32> = (0..88200)
        .map(|n| {
            let phase = 2. * std::f64::consts::PI * 220. * n as f64 / 44100.;
            // Same voiced harmonic structure as the existing WORLD oracle; three harmonics are
            // judged unvoiced by Harvest.
            (1..=16)
                .map(|harmonic| (phase * harmonic as f64).sin() * 0.2 / harmonic as f64)
                .sum::<f64>() as f32
        })
        .collect();
    document.edit_sources.lock_or_recover().insert(
        "ara://source".into(),
        Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 44100,
            planes: vec![samples],
            version: 0,
            _reservation: None,
        }),
    );
    let editor = owner.editor_session().unwrap();
    let (reply, receiver) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "world-view".into(),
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
    assert_eq!(timeline["clips"].as_array().unwrap().len(), 1);
    wait_for_source_files(&editor);
    {
        let live = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        assert!(live.tracks[0].compose_enabled);
        assert!(!live.clips[0].muted);
        assert_eq!(live.clips[0].track_id, live.tracks[0].id);
        assert!(std::path::Path::new(live.clips[0].source_path().as_ref().unwrap()).is_file());
    }
    let track = timeline["tracks"][0]["id"].as_str().unwrap();
    let analysis_deadline = Instant::now() + Duration::from_secs(15);
    while wait_for_analysis {
        let frames = call(
            &editor,
            &sink,
            &receiver,
            10,
            "get_param_frames",
            json!({"trackId":track,"param":"pitch","startFrame":0,"frameCount":400,"binary":false}),
        );
        if frames["orig"]
            .as_array()
            .is_some_and(|orig| orig.iter().filter_map(Value::as_f64).any(|p| p > 30.))
        {
            break;
        }
        assert!(
            Instant::now() < analysis_deadline,
            "原GUI真实get_param_frames分析未完成: {frames}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    call(
        &editor,
        &sink,
        &receiver,
        2,
        "set_param_frames",
        json!({"trackId":track,"param":"pitch","startFrame":0,"values":vec![64.;400],"checkpoint":true}),
    );
    {
        let accepted = owner.edit_state();
        let accepted = accepted.lock_or_recover();
        assert!(
            accepted.params["track"].pitch_edit_user_modified,
            "参数写入必须保留用户修改标记"
        );
        assert!(
            matches!(
                accepted.tracks[0].pitch_analysis_algo,
                PitchAnalysisAlgo::WorldDll
            ),
            "接受后的算法必须WORLD"
        );
        assert_eq!(accepted.params["track"].pitch_edit[100], 64.);
        // T2: derived arrays no longer enter the edit channel (`EditState::params` carries user
        // curves only); the criterion is "is this generation's baseline ready".
        if wait_for_analysis {
            assert!(
                document.baseline_is_ready("track"),
                "自动渲染的原线必须分析完成"
            );
        }
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while editor.applied.load(Ordering::Acquire) < editor.generation.load(Ordering::Acquire) {
        assert!(
            Instant::now() < deadline,
            "WORLD automatic apply failed: {:?}",
            editor.error.lock_or_recover()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut left = vec![0_f32; 8820];
    let mut right = vec![0_f32; 8820];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // SAFETY: both 8820-frame planes are alive; reads the output the actor actually published,
    // starting at 0.5 s.
    assert!(unsafe {
        owner.snapshots[0].copy_block(
            22050,
            44100,
            &mut crate::audio_abi::output_bus(&mut bus),
            8820,
        )
    });
    let correlation = |lag: usize| {
        let mut cross = 0_f64;
        let mut first = 0_f64;
        let mut second = 0_f64;
        for i in 0..left.len() - lag {
            let a = left[i] as f64;
            let b = left[i + lag] as f64;
            cross += a * b;
            first += a * a;
            second += b * b;
        }
        cross / (first * second).sqrt().max(1e-20)
    };
    let lag = (88..=245)
        .max_by(|a, b| correlation(*a).total_cmp(&correlation(*b)))
        .unwrap();
    let frequency = 44100. / lag as f64;
    eprintln!("automatic WORLD output frequency={frequency:.3}Hz target=329.63Hz");
    assert!(
        (frequency - 329.63).abs() < 8.,
        "MIDI64应约329.63Hz，实际{frequency}Hz；不能只改变gain"
    );
    editor.close();
}
/// While the original line is incomplete the user's curve is still saved, and "missing original
/// line" is not read as "nothing to process". Asserts static facts (the curve is in the
/// authority and recorded as an explicit edit; the original line is still absent), because the
/// gate is dynamic and would only test timing (see
/// `effect_only_analysis_gate_does_not_block_none_or_plain_mix`).
#[test]
fn pending_pitch_analysis_keeps_the_curve_and_still_needs_the_original_line() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let root = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        timeline.tracks[0].pitch_analysis_algo = PitchAnalysisAlgo::WorldDll;
        timeline.tracks[0].compose_enabled = true;
        timeline.tracks[0].id.clone()
    };
    // The user draws through the real write path (same as `write_authority_frames`): the curve
    // enters the authority only and display is composed from it.
    {
        let document = editor.document().expect("ARA 会话必须有文档");
        let host_root = root
            .strip_prefix(editor.namespace.as_str())
            .unwrap_or(root.as_str())
            .to_owned();
        document
            .write_authority_range(&host_root, "pitch", 0, &[64.; 200], None, true)
            .expect("参数写入必须成功");
    }
    editor.refresh_display_from_document();
    {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let entry = &timeline.params_by_root_track[&root];
        assert!(entry.pitch_edit_user_modified, "用户曲线必须被记为显式编辑");
        assert!(entry.pitch_orig_key.is_none(), "这一轮原线还没组装");
    }
    let bytes = owner.encode_state().unwrap();
    assert!(
        authority_curve_has_near(&bytes, "pitch_edit", 64., 1.5),
        "用户画的 64 必须落进权威"
    );
    editor.close();
}
/// Document key differs from this projection's key **and the projection fingerprint differs**:
/// write **no key at all**. The two mismatches must be told apart (clip sets differ = not
/// aligned yet; dropping the key would record that as "needs re-assembly"), and writing "this
/// projection's key" without a matching curve is worse than dropping it (see `pitch_ledger`).
#[test]
fn a_projection_divergence_writes_no_key() {
    let (_model, owner, _id) = fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let mut timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    let track_id = timeline.clips[0].track_id.clone();
    let root = timeline.resolve_root_track_id(&track_id).unwrap();
    let local_fingerprint =
        hifishifter_kernel::pitch_analysis::projection_fingerprint(&timeline, &root);
    let mut params = std::collections::BTreeMap::new();
    params.insert(
        root.clone(),
        TrackParamsState {
            pitch_orig_key: Some("document-key".into()),
            // Fingerprint differs from the local one: the projections cover different clip sets.
            pitch_projection_fingerprint: Some(local_fingerprint ^ 0xffff),
            ..Default::default()
        },
    );
    editor.install_document_params(&mut timeline, &params);
    let entry = &timeline.params_by_root_track[&root];
    assert_eq!(
        entry.pitch_orig_key.as_deref(),
        Some("document-key"),
        "投影分叉时不得改写内容键：它和曲线是一起组装出来的"
    );
    assert!(
        entry.pitch_layout_key.is_none(),
        "投影分叉时更不得盖章布局键 —— 那会让组装器以为曲线就是当前布局的"
    );
    assert!(
        entry.pitch_orig_pending_since_ms.is_none(),
        "分叉不是「在等组装」，不该记等待起点"
    );
}

/// **Regression: same projection, different content key: record "waiting for an assembly" but
/// keep the key.** `pitch_orig_key == None` only means "no original-line data at all" (I6);
/// re-assembly is not skipped because `build_pitch_job` compares the freshly computed key.
#[test]
fn a_key_mismatch_inside_one_projection_keeps_the_line_and_records_the_wait() {
    let (_model, owner, _id) = fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let mut timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    let track_id = timeline.clips[0].track_id.clone();
    let root = timeline.resolve_root_track_id(&track_id).unwrap();
    let local_fingerprint =
        hifishifter_kernel::pitch_analysis::projection_fingerprint(&timeline, &root);
    let mut params = std::collections::BTreeMap::new();
    params.insert(
        root.clone(),
        TrackParamsState {
            pitch_orig_key: Some("document-key".into()),
            pitch_projection_fingerprint: Some(local_fingerprint),
            ..Default::default()
        },
    );
    editor.install_document_params(&mut timeline, &params);
    let entry = &timeline.params_by_root_track[&root];
    assert_eq!(
        entry.pitch_orig_key.as_deref(),
        Some("document-key"),
        "键必须保留：它描述的是我们手上这条线，丢键等于宣称「没有原线数据」"
    );
    let started = entry
        .pitch_orig_pending_since_ms
        .expect("等待必须有起点，否则「等了多久」无从回答");

    // Over budget: better to show an old original line than grey the whole line out.
    let stale = super::import::session_now_ms()
        .saturating_sub(super::import::ASSEMBLY_PENDING_BUDGET_MS + 1);
    editor
        .pitch_assembly_pending
        .lock_or_recover()
        .insert(root.clone(), stale.min(started));
    editor.install_document_params(&mut timeline, &params);
    let entry = &timeline.params_by_root_track[&root];
    assert_eq!(
        entry.pitch_orig_key.as_deref(),
        Some("document-key"),
        "超过预算之后必须保留旧键（线是旧的，但看得见）"
    );
    assert!(
        entry.pitch_orig_pending_since_ms.is_none(),
        "超预算之后等待结束，不再记起点"
    );
}

/// **Regression: the parameter version must advance when the baseline really changed and stay
/// put in steady state.** The payload's `params_revision` used to reuse `generation`, which only
/// parameter writes advance, so a stretch did not make the frontend re-fetch (symptom one);
/// steady state must be a complete no-op or the editor re-fetches an unchanged window.
#[test]
fn a_baseline_publication_advances_the_params_revision() {
    let (_model, owner, _id) = fixture();
    let editor = owner.editor_session().unwrap();
    let before = editor.params_revision();
    editor.note_analysis_baseline_published(false);
    assert_eq!(
        editor.params_revision(),
        before,
        "没有新基线时不得推进参数版本（否则就是每秒一次的重取风暴）"
    );
    editor.note_analysis_baseline_published(true);
    assert!(
        editor.params_revision() > before,
        "基线真的换了 ⇒ 前端必须重取这一窗"
    );
}

/// **Regression: the timeline payload carries the parameter version, not the edit generation**
/// (the frontend reads the number in the payload); also pins that pure polling does not advance.
#[test]
fn the_timeline_payload_carries_the_params_revision() {
    let (_model, owner, _id) = fixture();
    let editor = owner.editor_session().unwrap();
    let (reply, rx) = mpsc::channel();
    let (events, _) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "params-revision".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let first = call(&editor, &sink, &rx, 1, "get_timeline_state", json!({}));
    assert_eq!(
        first["params_revision"].as_u64(),
        Some(editor.params_revision()),
        "载荷里的参数版本必须就是会话里那一个"
    );
    // Pure polling: the version stays.
    let second = call(&editor, &sink, &rx, 2, "get_timeline_state", json!({}));
    assert_eq!(
        second["params_revision"].as_u64(),
        first["params_revision"].as_u64(),
        "纯轮询不得推进参数版本"
    );
    // Baseline changed: the payload must advance (the frontend advances `paramsEpoch`, re-fetches).
    editor.note_analysis_baseline_published(true);
    let third = call(&editor, &sink, &rx, 3, "get_timeline_state", json!({}));
    assert!(
        third["params_revision"].as_u64().unwrap() > first["params_revision"].as_u64().unwrap(),
        "基线换了之后载荷必须带新版本：{third}"
    );
}
