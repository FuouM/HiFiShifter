use super::*;

/// 原前端以base+position消费；停播seek也必须得到宿主绝对位置。
#[test]
fn host_cursor_is_absolute_once_and_tracks_stopped_seeks() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    // 时钟投影与分析无关；标记夹具已加载，避免为四帧源启动异步ONNX预热。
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
    // 【为什么播放位置是立即断言、而时间线要等】两者走的是不同的通路：播放状态
    // 直接读时钟投影（同步），时间线是后台投影线程写进 `editor.timeline` 的快照。
    // 立刻断言快照，在空闲机器上 20 ms 内就对，在 4 核 runner 上就会输给投影线程 ——
    // 实测 CI 上这条偶发失败、本地连跑三次全过。判据因此写成"最终会一致"，与
    // 同文件 `host_changes_and_bpm_sync_automatically_without_reloading` 一致。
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
/// 宿主tempo/geometry通知必须在无人点击重新载入时进入原GUI。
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
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .as_mut()
        .unwrap()
        .clips[0]
        .start_sec = 2.;
    document.revision.fetch_add(1, Ordering::AcqRel);
    let deadline = Instant::now() + PROJECTION_CATCH_UP;
    loop {
        let synced = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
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
/// 倒放是**宿主**的既有状态，现在**照常物化**（不再隔离），且绝不让整份会话失败。
///
/// 【为什么这条是本测试的重点】此前 `ensure_loaded` 里一句
/// `any(|clip| clip.reversed)` 就 `Err`，于是"一个片段倒放"升级成"整个插件打不开"。
/// 中间态是 `ReversePolicy::Isolate`：不物化、界面按"由 REAPER 处理"显示 —— 它只
/// 解决"不打死会话"，代价是倒放片段**永远渲染不出来**。F-4 判明 ARA 报镜像坐标后，
/// 播种层（`project_host_take_facts_locked`）把窗口翻回正向，内核的倒放数学自会反向
/// 取窗，所以现在 `Materialize`：倒放 clip 照常带源。
#[test]
fn a_reversed_clip_is_materialized_instead_of_failing_the_session() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let mut timeline = document
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
    let clip = &mut timeline.as_mut().unwrap().clips[0];
    clip.reversed = true;
    clip.takes[0].reversed = true;
    drop(timeline);
    let editor = owner.editor_session().unwrap();
    // 会话照常加载 —— 既不整份失败，也不再隔离。
    wait_for_source_files(&editor);
    let loaded = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clone();
    let clip = &loaded.clips[0];
    assert!(clip.reversed, "宿主事实要保留下来，界面才能显示倒放标记");
    assert!(
        clip.source_path.is_some(),
        "倒放 clip 现在照常物化：内核按反向窗口消费这份正向 PCM"
    );
    assert!(
        clip.takes.iter().all(|take| take.source_path.is_some()),
        "take 层同样带源引用（否则 normalize_takes 会把扁平投影清空）"
    );
    // 倒放 clip 也必须纳入分析：分析读正向完整源，装配期再整体翻转。
    // 排除它会让 f0 全零 ⇒ 只剩气声（用户报障的另一半）。
    assert!(
        editor.analysis_timeline().clips.iter().any(|c| c.reversed),
        "倒放 clip 必须出现在分析时间线上"
    );
    // 播放观察照常工作（此前那条路径被整份失败连带打断）。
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
/// 方向 / 循环源 / 声道模式是 ARA 表达不到的渲染输入，**必须**参与工作区指纹。
///
/// 【为什么这是回归测试】宿主倒放一条 take 后，`prepare_job` 只看 `PreparedVersion`
/// （model/edit/epoch/scope/keys），而 `ensure_loaded` 早退只看工作区投影。此前
/// 方向既不进 `render_epoch`（只有淡变长度有写者）也不进投影指纹（只哈希
/// `params_by_root_track` / `tracks`，不含 `clips`）—— 于是倒放后既不重载也不重渲染，
/// 用户听到的还是旧的正向音频，直到手动编辑一次才被 `edit` 分量带出来。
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

    // 幂等：同样的方向再投影一次不得继续变化（否则每轮清单刷新都会重载）。
    let again = document.workspace_projection().unwrap();
    assert_eq!(after, again, "同一份渲染事实必须产生同一个指纹");
    owner.editor_session().unwrap().close();
}

/// **不变量：编辑会话中的"未就绪"是暂缓，不是宿主冲突。**
///
/// 【为什么这是回归测试】`ready` 的语义是"ARA 是否已重新交付可用输入"，会被会话内
/// 的**真实内容变化**（几何、增删 region、源内容）按回 `false`。但 `ensure_loaded`
/// 此前把"未就绪"一律判成宿主冲突，而插件自己的写回同样会触发这条通路 —— 于是用户
/// 每做一次编辑都撞一串"尚未应用：Conflict: host changed"（自伤正反馈，与宿主是否
/// 真的变了无关）。会话状态必须被单独识别：会话中 → 暂缓；非会话中 → 才是真冲突。
#[test]
fn a_mid_session_not_ready_window_is_deferred_instead_of_reported_as_a_conflict() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);

    // 会话内的一次真实内容变化：`ready` 被按回 false，而宿主尚未发 `endEditing`。
    document.model_settled.store(false, Ordering::Release);
    document.editing_session.store(true, Ordering::Release);
    document.revision.fetch_add(1, Ordering::AcqRel);
    let deferred = editor.ensure_loaded(false);
    assert!(
        deferred.is_ok(),
        "会话中的未就绪必须暂缓（等 endEditing 收敛），不得报成宿主冲突：{deferred:?}"
    );

    // 同一状态、但**不在**会话中 ⇒ 宿主真的没交付输入，仍是冲突，不能被暂缓语义吞掉。
    document.editing_session.store(false, Ordering::Release);
    let conflict = editor.ensure_loaded(false);
    assert!(
        conflict.is_err(),
        "非会话状态下的未就绪仍是真冲突，否则真正的宿主故障会被静默"
    );
    editor.close();
}
/// **宿主改完内容却不再收口时，窗口必须继续可用，而不是永久 Conflict。**
///
/// 【为什么这是问题二/三的主回归】`clear_renderers` 把 `ready` 按回 false，
/// 而它只在宿主发 `endEditing` / `notifyModelUpdates` 时才被 `remap_and_log`
/// 置回真。后台恢复与工程加载的中段常常两者都不发 —— 旧行为会让之后每一次
/// `ensure_loaded` 都返回 Conflict，窗口永久停在旧读数上。
#[test]
fn an_observed_change_without_end_editing_keeps_publishing() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);

    // 宿主内容变化（记录时刻），随后不发收口。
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

/// **ARA-only 全链路**：宿主只提供 ARA、没有原生扩展时，加载仍必须给出带媒体的时间线，
/// 后端如实报告为只读的 `AraOnly`。
///
/// 【为什么这是解耦的核心验收】此前"没有 REAPER"与"有 REAPER 但缺 API"无法区分，
/// 退化形态一律是空时间线。这条测试用一个**没有 `ui_tracks`** 的文档（即 ARA-only
/// 宿主的形状）驱动真实会话：加载 → 出时间线 → 片段带媒体身份（不是占位）→ 授权
/// PCM 已物化（波形与渲染输入可用）。后端身份与能力位也必须如实反映"片段几何只读"。
#[test]
fn an_ara_only_host_loads_a_timeline_with_media_and_reports_read_only() {
    use hifishifter_kernel::editor::host::HostKind;
    let (model, owner, _identity) = fixture();
    let document = model.session();
    // 前提：ARA-only 宿主的形状就是"没有任何宿主清单"。
    assert!(document.ui_tracks_snapshot().is_empty());
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);

    // 后端身份：没有原生适配器 ⇒ ARA-only，且片段几何只读。
    let backend = owner.host_backend();
    assert_eq!(backend.kind(), HostKind::AraOnly);
    assert!(backend.native().is_none());
    let caps = backend.capabilities();
    assert!(caps.clip_geometry, "ARA 直接给出 region 几何");
    assert!(!caps.clip_write, "ARA-only 后端不得宣称可写片段几何");

    // 时间线：clip 带媒体身份，不是"等待宿主提供音频"的占位。
    let timeline = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clone();
    assert_eq!(timeline.clips.len(), 1, "ARA-only 也必须出时间线");
    let source = timeline.clips[0]
        .source_path
        .clone()
        .expect("ARA 授权 PCM 必须给出媒体路径，而不是占位");
    // 插件把 ARA 授权 PCM 物化成会话本地的 wav，`source_path` 指向它。
    assert!(
        source.ends_with(".wav"),
        "媒体路径应指向物化后的本地 PCM：{source}"
    );
    // 波形与渲染输入共用同一份授权 PCM：能取到源即证明两者都可用。
    assert_eq!(
        editor.check_source(&source),
        SourceCheck::Ready,
        "授权 PCM 必须已物化，波形/渲染输入才可用"
    );
    document.close();
}
/// 真实宿主正向倍率不再被GUI挡住；take的源窗口和项目时长保留各自坐标。
#[test]
fn forward_time_stretch_loads_the_real_host_geometry_in_original_gui_state() {
    let (model, owner, _identity) = fixture();
    let document = model.session();
    {
        let mut timeline = document
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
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
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
    assert_eq!(timeline.clips[0].playback_rate, 0.5);
    assert_eq!(timeline.clips[0].length_sec, 8.0 / 44100.0);
    drop(timeline);
    editor.close();
}

/// GUI保持连续只读请求时，150ms到期的自动应用仍应先行，不能等FIFO空闲才渲染。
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
/// 实际合成尚占actor时，播放态查询不得等待编辑timeline锁；参数权威仍走原队列。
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
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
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
/// **模型还没收口时，这一轮是“被取代”，不是“渲染失败”。**
///
/// 【为什么判据变了】旧实现在渲染入口问一次 `ready`，未就绪就报
/// `Conflict: host model changed during automatic apply`（code 17），于是每次宿主
/// 内容变化都会在状态栏闪一条红字、消耗重放预算、8 次之后退避到 5 秒。而那一刻
/// 我们**什么都没算** —— 正确的回答是“稍后重排”，不是“失败”。
///
/// 【这条用例仍然钉住原来那半边性质】恢复必须是**自动**的：模型收口之后不需要用户
/// reload，自动渲染自己就能把这一代应用上去。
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
    // 宿主暂时未就绪 ⇒ 渲染暂时失败（局部/暂时，不是文档级故障）。
    document.model_settled.store(false, Ordering::Release);
    call(
        &editor,
        &sink,
        &rx,
        2,
        "set_track_state",
        json!({"trackId":loaded["tracks"][0]["id"],"volume":0.5}),
    );
    // 【被取代 = 静默】它既不写红字、也不进 `self.error`（那个位置是“终态、要用户
    // 处置”的）。`clear_render_error` 会被调用，因此这里断言的是“保持为空”。
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(300) {
        let reported = editor.render_error.lock_or_recover().clone();
        assert!(reported.is_none(), "模型未收口不是渲染失败：{reported:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(editor.error.lock_or_recover().is_none());
    assert_eq!(editor.applied.load(Ordering::Acquire), 0);
    // 宿主恢复就绪 ⇒ 自动重试必须自己回到可用状态，不需要 reload。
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
/// 没有手绘pitch的HiFiGAN气声/张力/共振峰也**要求**原线；None与纯混音不要求。
///
/// 【为什么断言的是渲染门禁而不是 `requires_analysis`】"这条配置要不要原线"是**静态**
/// 事实（`does_clip_need_processor_render`），而"现在要不要等"是**动态**问题 ——
/// 后者还要减去"已经证明产不出"的那些内容（见 `clip_pitch_analysis_can_be_produced`）。
/// 用一个会随调度时机变化的读数去钉静态事实，测出来的只会是时序：夹具的 4 帧素材
/// 本来就分析不出东西，它的内容键随时可能被标成"产不出"。所以这条按内核的静态判据
/// 断言，动态那一半由 `a_root_whose_line_can_never_be_produced_stops_blocking_the_render`
/// 在**内核侧**钉住。
#[test]
fn effect_only_analysis_gate_does_not_block_none_or_plain_mix() {
    let (_model, owner, _identity) = fixture();
    let editor = owner.editor_session().unwrap();
    wait_for_source_files(&editor);
    let mut timeline = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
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
