use super::*;

/// **诊断**：素材长度 → "画一条线"到"输出是处理结果"要多久。
///
/// 【为什么值得留着】它回答的是 `ANALYSIS_PENDING_CEILING` 那个 60 秒到底合不合理：
/// 上限太低会把**正常**的慢分析判成卡死，太高则让真卡死多冻用户一分钟。实测
/// （48 kHz，含首次加载 ONNX 会话）：2 秒素材 ≈ 9.9 s、10 秒 ≈ 5.3 s、30 秒 ≈ 5.7 s
/// —— 时间**几乎全在一次性模型加载**上，不随素材长度增长。所以 60 秒对常规素材有
/// 两个数量级的余量，而真正需要调的是"卡死"那一侧（现在到顶只放弃**等待**，
/// 不再放弃渲染）。
///
/// 默认忽略：它要跑一次真分析 + 真合成（数十秒），不属于每次都要跑的回归。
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
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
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

/// **画完参数线之后，播放必须真的听到处理结果 —— 由 actor 自己收敛。**
///
/// 【为什么这条必须存在】前面两条只钉到"渲染输入里带着曲线"，而用户的判据是
/// **听到**。中间还有三步会各自静默失效：分析门禁（`start_capture_render` 早退）、
/// 版本闸（跳过这次合成）、输出仲裁（发布出来的不是处理结果）。
///
/// 【为什么必须让**真 actor** 跑】自动应用的重试与放弃全部发生在 actor 循环里
/// （`RetryState::classify` 的 2 秒判定、60 秒上限、`settled`）。手工一步步调
/// `start_capture_render` 会把那一整套绕过去 —— 而用户报障的正是"卡在正在自动
/// 应用"：那恰恰是 `settled` 之后的状态。所以这里只投一条真实命令，剩下交给 actor。
#[test]
fn a_drawn_curve_reaches_the_processed_output() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session.ensure_loaded(true).unwrap();
        let root = session
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
            .params_by_root_track
            .keys()
            .next()
            .unwrap()
            .clone();
        assert!(owner.capture().has_material(), "夹具必须真的录到了素材");
        // 与前端完全同一条路：排队 → actor 分发 → `params::set_param_frames`。
        // 这就是"用户画了一条音高线"，而 actor 会因此自己排一次自动渲染。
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
        // 现在**什么都不做**，只等 actor 自己收敛。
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

/// **只发布、不标脏的曲线改动也必须推进渲染版本。**
///
/// 【为什么这条必须存在】`convert_mix_param`（前端"换算"菜单）把音量曲线换算成
/// dyn 曲线并 `publish_timeline`，但**不调 `mark_dirty`**。版本闸若只认编辑代次，
/// 那种改动不会推进版本 ⇒ 渲染被跳过 ⇒ 换算完的曲线永远不生效 —— 用户看到的就是
/// "画完参数线不生效"。这里按同一形状喂（只发布），把这条钉住。
#[test]
fn a_published_timeline_change_advances_the_render_version_without_marking_dirty() {
    let owner = capture_owner_with_a_take();
    let session = owner.editor_session().unwrap();
    session.ensure_loaded(true).unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let before = owner.capture_render_input(true).unwrap().unwrap().1;
        // 模拟 `convert_mix_param` 的收尾：发布，但不标脏。
        let snapshot = session
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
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

/// **重载不得占用"用户编辑"的票据。**
///
/// 【为什么这是"永远是直通"的回归测试】`request_reload` 此前自增 `submitted`，
/// 而 `processed` 只在 `Job::Request` 到达且 `mutates_audio` 为真时兑付
/// （`capture_*` 不在那个名单里，它也不产生 `Job::Request`）。于是
/// `processed < submitted` 恒真 ⇒ actor 每 1ms 空转一次、`start_render` 永远
/// 走不到 ⇒ 一次合成都排不出去 ⇒ 用户听到的永远是直通。
#[test]
fn a_reload_does_not_consume_the_edit_ticket() {
    // 【为什么用没有素材的会话】本用例只钉票据账本，不该付一次真合成的代价
    // （debug 构建下模型加载可达分钟级）。空时间线同样会走 `request_reload`
    // 的完整路径：置标志 → 唤醒 actor → 消费重载。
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
    // 专用唤醒必须真的到达 actor，并且重载标志最终被消费。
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

/// **回归：一次装配发布不许让已经发布的淡变闪回 0。**
///
/// 【现场原形】REAPER ARA 拖动 item：`[ara] item map` 在 `unbound=0` 与
/// `unbound=1` 之间来回（≈4.5 次/秒）。每来回一次就是一次完整的装配发布，而
/// `clip_ids` 跟着变（挂不上的那条 region 从表里消失）⇒ `document.revision` 前进
/// 一步 ⇒ `cached_geometry` 的判据失效 ⇒ `ui_fade_projection` 这一轮一条都覆盖
/// 不到。旧实现把那份「覆盖 0 条」的时间线**整份**盖到界面上，于是所有 clip 的
/// 淡变同时闪回 0 长度，下一拍缓存有效时才恢复。
///
/// 【这条用例钉的是组合，不是任何一行】淡变值在装配层就已经丢了（见
/// `assembly::inherit_presentation`），而闪回发生在「空投影被当成 0 投影」这一步。
/// 两个修法各管一半，缺任何一个这条用例都会红。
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
    // 清单：一条轨、一个 item。`present_host_inventory` 是 GUI 淡变在非 ARA 侧的
    // 唯一写者，而它读的就是这份 `UiItem.geometry`。
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.items.truncate(1);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    document.ui_geometry_revision.fetch_add(1, Ordering::AcqRel);
    // 让装配真的跑一次：夹具的文档时间线里已经有 clip，而装配器只在
    // 「ARA 模型交付过」之后才允许覆盖它。
    document.ara_model_seen.store(true, Ordering::Release);
    document.note_assembly_input_changed();
    // 【为什么重试】flush_pending_assembly 在拿不到事务时会留标记给下一个 tick；
    // 整包并行跑时另一个线程可能正持事务，单次调用会直接返回。这里按最终一致
    // 等它发布，而不是把“这一拍没拿到锁”判成“装配没有产出”。
    let deadline = Instant::now() + PROJECTION_CATCH_UP;
    loop {
        document.flush_pending_assembly();
        let ready = document
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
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
    // 【旧实现盖上去的那个值】装配产出的 clip 淡变恒为 0（输入 `ItemRow` 里没有
    // 这些字段），而旧实现把整份工作区时间线覆盖到界面上 —— 盖的就是这个 0。
    {
        let timeline = document
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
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
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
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

    // 一次装配发布：`cached_geometry` 的判据是 `cached.model == document.revision`。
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
