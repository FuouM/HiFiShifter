use super::*;

/// 同一ARA源ID换为不同PCM后，原线从57重建为69，保留目标60；不靠读取原线推动分析。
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
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
            .params_by_root_track
            .get(root)
            .is_some_and(|params| params.pitch_orig_key.is_some())
    });
    let old_path = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clips[0]
        .source_path
        .clone()
        .unwrap();
    assert!(
        (editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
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
        let _transaction = document.transaction.lock_or_recover_named(
            crate::sync::DOCUMENT_TRANSACTION,
            crate::sync::LockRank::Transaction,
        );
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
    // 【内容换代必须由发布方声明】见 `ClipContentIdentity`：内容键读的是身份里的
    // 代次，而代次只有发布方知道（此前靠"物化文件名变了"间接表达 —— 那是把文件
    // 系统的实现细节当成内容身份，一旦身份改成稳定的源 ID 就失效）。
    // 【为什么在事务之外】它要拿 region 表的锁；在持有文档事务时去拿，会把
    // "transaction → region_rows" 这条锁序变成两把锁互相等待。
    assert!(
        model.note_source_content_changed("ara://source"),
        "the fixture publishes this source"
    );
    wait(&|| {
        let timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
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
            .lock_or_recover_ranked(crate::sync::LockRank::Edits)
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
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
    assert_ne!(
        timeline.clips[0].source_path.as_deref(),
        Some(old_path.as_str())
    );
    assert_eq!(timeline.params_by_root_track[root].pitch_edit[100], 60.);
    drop(timeline);
    document.close();
}
/// 真actor的自动调度消费快速写入/undo/redo，不调用手工render函数冒充自动应用。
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
        // SAFETY: 两个四帧可写平面完整覆盖copy_block，owner与snapshot仍存活。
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
/// WORLD自动作业实际改变音高；频率从输出PCM独立自相关估算，不读参数分析结果。
#[test]
fn automatic_world_pitch_changes_real_pcm_without_manual_submit() {
    world_pitch_case(true);
}
/// 分析前落笔也需自动收敛，不依赖GUI不停请求get_param_frames才能供修音音频。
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
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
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
            // 与既有WORLD oracle相同的有声谐波结构；三谐波被Harvest判为清音。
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
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        assert!(live.tracks[0].compose_enabled);
        assert!(!live.clips[0].muted);
        assert_eq!(live.clips[0].track_id, live.tracks[0].id);
        assert!(std::path::Path::new(live.clips[0].source_path.as_ref().unwrap()).is_file());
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
        // 【T2：派生数组不再进编辑通道】`EditState::params` 只承载用户曲线；
        // 原线住在文档的基线层，判据因此从"编辑态里有没有 pitch_orig"改成
        // "这一代的基线是否已就绪"。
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
    // SAFETY: 两个8820帧平面存活，读取实际已经由actor发布的0.5秒起输出。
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
/// 原线还没到齐时：用户的曲线必须照常保存，而"缺原线"不能被当成"不用处理"。
///
/// 【为什么断言静态判据，而不是"`apply` 必须失败"】门禁是**动态**读数（"这份内容还
/// 产不产得出来"），它会随调度时机变化 —— 拿它去钉"不能假报已应用"，测出来的只会
/// 是时序（同一条理由写在 `effect_only_analysis_gate_does_not_block_none_or_plain_mix`
/// 的说明里；动态那一半由内核侧的 `a_root_whose_line_can_never_be_produced_stops_blocking_the_render`
/// 钉住）。这里钉两件**静态**事实：曲线进了权威、并被记成显式编辑；而原线仍然缺席
/// —— 也就是"缺原线"没有被当成"不用处理"（"这条 clip 仍要求处理器渲染"由
/// `effect_only_analysis_gate_does_not_block_none_or_plain_mix` 单独钉住）。
#[test]
fn pending_pitch_analysis_keeps_the_curve_and_still_needs_the_original_line() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let root = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        timeline.tracks[0].pitch_analysis_algo = PitchAnalysisAlgo::WorldDll;
        timeline.tracks[0].compose_enabled = true;
        timeline.tracks[0].id.clone()
    };
    // 用户画线走**真实写入路径**（与 `write_authority_frames` 同一个函数）：曲线只进
    // 权威，显示由权威合成。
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
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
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
/// 文档键与本投影键不同、**投影指纹也不同** ⇒ **一个键都不写**。
///
/// 【为什么这两种失配必须分开】「两份时间线的 clip 集合不同」是**还没对齐**，丢键只会
/// 把「等一次对齐」记成「要重组装」，而重组装要等的正是那份永远等不到的输入 —— 界面于是
/// 把原线画成「未组装」的半透明状态。只有「同一份投影、不同内容/几何」才是真的需要重组装。
///
/// 【为什么分叉时也不能写"本投影的键"】曲线与「它属于哪一份布局」是不可分割的一对
/// （见 `pitch_ledger`）。上一轮这里写入了 `pitch_orig_key = Some(local_content)` 却没有
/// 对应的曲线 —— 比丢键更糟：丢键至少会触发一次组装，而"键在、曲线不在"让这条根永久
/// 停在"已组装"上，界面画的是上一份布局的线。
#[test]
fn a_projection_divergence_writes_no_key() {
    let (_model, owner, _id) = fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let mut timeline = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
    let track_id = timeline.clips[0].track_id.clone();
    let root = timeline.resolve_root_track_id(&track_id).unwrap();
    let local_fingerprint =
        hifishifter_kernel::pitch_analysis::projection_fingerprint(&timeline, &root);
    let mut params = std::collections::BTreeMap::new();
    params.insert(
        root.clone(),
        TrackParamsState {
            pitch_orig_key: Some("document-key".into()),
            // 与本地指纹不同 ⇒ 两份投影覆盖的 clip 集合不一样。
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

/// **回归：同一份投影、不同内容键 ⇒ 记"在等一次组装"，但键保留。**
///
/// 【为什么不再丢键】`pitch_orig_key` 为 `None` 只该表示"这条根真的还没有任何原线
/// 数据"（I6）。用它表达"需要重组装"会让 `get_param_frames` 回一份空 `orig`
/// （前端按"同窗口空响应"保留旧数组，于是界面与后端各说一份），也让渲染门禁以
/// "键为空"为据把这条轨静音到组装跑完为止。
///
/// 【重组装不会因此被跳过】`build_pitch_job` 拿本投影**现算**的内容键与 entry 里的
/// 旧键比，两者不同就排一次组装 —— 与键是否为空无关。
#[test]
fn a_key_mismatch_inside_one_projection_keeps_the_line_and_records_the_wait() {
    let (_model, owner, _id) = fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let mut timeline = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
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

    // 超过预算：宁可显示一份旧原线，也不要把线整条变灰。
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

/// **回归：参数版本必须随"基线真的换了"前进，且稳态下不动。**
///
/// 【为什么这条是症状一的根因读数】时间线载荷里的 `params_revision` 此前复用
/// `generation` —— 一个只有**参数写入**才会前进的编辑计数器。拉伸一个 item 只改
/// 几何，于是版本不动 ⇒ 前端不重取 ⇒ 原始音高线（虚线）停在旧数组上，直到用户
/// 再画一笔才"突然"恢复。
///
/// 另一半同样重要：稳态必须**彻底 no-op**。`complete_cached_analysis` 被每次
/// `get_timeline_state` 与每轮渲染入口调用，若它无条件推进版本，参数编辑器会为一个
/// 没变的窗口反复取数（现场读数 `ui.fetch.repeat` 同一窗口每秒 6 次）。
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

/// **回归：时间线载荷带的是参数版本，不是编辑代次。**
///
/// 【为什么要钉在载荷上】计数器对了、但载荷仍旧读 `generation` 的话，症状一原样不动 ——
/// 前端读的是载荷里的那个数。这条同时钉住"纯轮询不推进"（同一个数原样返回）。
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
    // 纯轮询：版本不动。
    let second = call(&editor, &sink, &rx, 2, "get_timeline_state", json!({}));
    assert_eq!(
        second["params_revision"].as_u64(),
        first["params_revision"].as_u64(),
        "纯轮询不得推进参数版本"
    );
    // 基线换了：载荷必须跟着前进（前端据此推进 `paramsEpoch` 并重取）。
    editor.note_analysis_baseline_published(true);
    let third = call(&editor, &sink, &rx, 3, "get_timeline_state", json!({}));
    assert!(
        third["params_revision"].as_u64().unwrap() > first["params_revision"].as_u64().unwrap(),
        "基线换了之后载荷必须带新版本：{third}"
    );
}
