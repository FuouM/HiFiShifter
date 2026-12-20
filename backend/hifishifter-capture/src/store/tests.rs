use super::*;

fn store() -> CaptureStore {
    let store = CaptureStore::default();
    store.note_project_rate(48_000.0);
    store
}

/// **T19: a block deferred by lock contention is replayed into the take.**
///
/// Why this is the third main regression for symptom 1: while a non-audio thread
/// holds the capture lock (refilling spares, collecting segments, UI reads), the
/// audio thread's try_lock fails. The old code dropped the block outright, so
/// expected_next no longer matched and the projection left a hole in the snapshot -
/// audible as music disappearing and then restarting.
#[test]
fn a_block_deferred_by_lock_contention_is_replayed_into_the_take() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.4_f32; 512].into_boxed_slice());
    // Hold the lock: from here on, on_block's try_lock must fail.
    let guard = store.capture.lock_or_recover();
    store.on_block(InputBlock {
        start: 0,
        frames: 512,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    assert_eq!(store.bypass_pending(), 1, "the block must be deferred");
    drop(guard);
    // Feed the next block: the deferred one must be replayed first, then this.
    store.on_block(InputBlock {
        start: 512,
        frames: 512,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    assert_eq!(
        store.bypass_pending(),
        0,
        "the slot must be empty after replay"
    );
    assert_eq!(
        store.bypass_counters(),
        (0, 1),
        "the block must be saved, not lost"
    );
    let _ = store.stop();
    let (timeline, _, _) = store.render_input().expect("has material");
    // Two adjacent blocks make one clip. If the first had been dropped there would
    // be two clips and a hole between them.
    assert_eq!(
        timeline.clips.len(),
        1,
        "a deferred block must be replayed; dropping it leaves a hole in the snapshot"
    );
}

/// **T19: an overflowing bypass counts the drop instead of losing it silently.**
#[test]
fn an_overflowing_bypass_counts_the_drop_instead_of_losing_it_silently() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.4_f32; 512].into_boxed_slice());
    let guard = store.capture.lock_or_recover();
    for index in 0..(BYPASS_SLOTS + 2) as i64 {
        store.on_block(InputBlock {
            start: index * 512,
            frames: 512,
            sample_rate: 48_000.0,
            planes: [Some(samples), Some(samples)],
            playing: true,
        });
    }
    assert_eq!(store.bypass_pending(), BYPASS_SLOTS, "slots are full");
    let (dropped, _) = store.bypass_counters();
    assert_eq!(dropped, 2, "the overflow must be counted");
    drop(guard);
}
/// 没声明工程率时不能开始录制：段容量无从确定。
#[test]
fn arming_requires_a_declared_project_rate() {
    let store = CaptureStore::default();
    assert!(store.start().is_err());
    store.note_project_rate(48_000.0);
    assert!(store.start().is_ok());
}

/// 录制 → 停止 → 产生一个带片段的 take。
#[test]
fn a_capture_round_trip_produces_a_take_with_clips() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.4_f32; 4096].into_boxed_slice());
    for index in 0..4_i64 {
        store.on_block(InputBlock {
            start: index * 4096,
            frames: 4096,
            sample_rate: 48_000.0,
            planes: [Some(samples), Some(samples)],
            playing: true,
        });
    }
    let id = store.stop().unwrap();
    let status = store.status();
    assert_eq!(status.state, "ready");
    assert_eq!(status.active_take, Some(id));
    assert_eq!(status.take_count, 1);
    let (timeline, regions, sources) = store.render_input().expect("有素材");
    assert_eq!(timeline.clips.len(), 1, "连续块应合成一个片段");
    assert_eq!(regions.len(), 1);
    assert_eq!(sources.len(), 1);
    assert!(store.has_material());
}

/// **一次全是静音的录制仍然是素材。**
///
/// 【为什么这条必须存在】投影会把整片全静音的部分裁掉（`timeline::project` 的
/// `is_silent` 分支），所以一次全静音的录制 `summary.clips == 0`。而 `has_material`
/// 此前正是按 `clips > 0` 判的 —— 于是"插件没被接到这条轨的音频上"这种最常见的
/// 失败会被算成"没有素材"：输出仲裁跳过原始磁带那一档、直接落到**透传宿主原声**。
/// 那听起来是有声音的，于是"编辑没生效"反而比静音更难发现。
///
/// 素材的存在由"有没有 take"回答，不是由"投影后还剩几条片段"回答。
#[test]
fn an_all_silent_recording_is_still_material() {
    let store = store();
    store.start().unwrap();
    let silence: &'static [f32] = Box::leak(vec![0.0_f32; 4096].into_boxed_slice());
    for index in 0..2_i64 {
        store.on_block(InputBlock {
            start: index * 4096,
            frames: 4096,
            sample_rate: 48_000.0,
            planes: [Some(silence), Some(silence)],
            playing: true,
        });
    }
    store.stop().unwrap();
    assert_eq!(store.status().take_count, 1, "录到了一段时间");
    assert_eq!(
        store.takes.lock_or_recover()[0].summary.clips,
        0,
        "前提：投影确实把它全裁掉了（这就是此前的失效现场）"
    );
    assert!(
        store.has_material(),
        "有 take 就有素材 —— 否则静音录制后仲裁会掉到透传宿主原声"
    );
    assert!(
        store.raw_tape().is_some(),
        "原始磁带必须建得出来（全零，但语义正确）"
    );
}

/// 已录过素材时再次按录制：先 promote 旧 take，再开新 take。
#[test]
fn starting_again_finishes_the_previous_take_instead_of_extending_it() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.2_f32; 512].into_boxed_slice());
    store.on_block(InputBlock {
        start: 0,
        frames: 512,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    // 第二次按录制：旧 take 必须先落袋，不能把新一遍续在旧段上。
    store.start().unwrap();
    assert_eq!(store.status().take_count, 1);
    store.on_block(InputBlock {
        start: 0,
        frames: 512,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    let id = store.stop().unwrap();
    assert_eq!(store.status().take_count, 2);
    assert!(id >= 2);
}

/// 取消录制不留 take。
#[test]
fn cancelling_leaves_no_take() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.4_f32; 1024].into_boxed_slice());
    store.on_block(InputBlock {
        start: 0,
        frames: 1024,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    store.cancel();
    assert_eq!(store.status().take_count, 0);
    assert!(!store.has_material());
}

/// 观察位如实反映"宿主给过什么"，而且**不需要先武装**。
///
/// 【为什么"不需要武装"是这条测试的重点】面板的录制按钮由 `canCapture`
/// （= `saw_context`）门控，而观察此前发生在武装之后 —— 于是"必须先录一次才能录"，
/// 按钮永远是灰的，Capture 在**所有**宿主上都用不了。观察必须与武装无关。
#[test]
fn observation_bits_record_what_the_host_did_without_being_armed() {
    let store = store();
    let status = store.status();
    assert!(!status.saw_context && !status.saw_input && !status.saw_offline);
    assert!(!status.host_playing);
    store.note_offline();
    let samples: &'static [f32] = Box::leak(vec![0.1_f32; 256].into_boxed_slice());
    // 注意：**没有** `store.start()` —— 这正是回归点。
    store.observe(&InputBlock {
        start: 0,
        frames: 256,
        sample_rate: 48_000.0,
        planes: [Some(samples), None],
        playing: true,
    });
    let status = store.status();
    assert!(
        status.saw_context,
        "见过 ProcessContext 就必须记下来，否则录制按钮永远点不动"
    );
    assert!(status.saw_input && status.saw_offline);
    assert!(status.host_playing, "播放状态是实时读数");
    assert!(!store.is_armed(), "观察不该顺手把录制武装起来");
}

/// 播放状态是**实时**读数：停止之后必须回落，否则面板会一直说"宿主在播放"。
#[test]
fn the_playing_reading_follows_the_host_instead_of_latching() {
    let store = store();
    let samples: &'static [f32] = Box::leak(vec![0.1_f32; 16].into_boxed_slice());
    let block = InputBlock {
        start: 0,
        frames: 16,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    };
    store.observe(&block);
    assert!(store.status().host_playing);
    store.observe(&InputBlock {
        playing: false,
        ..block
    });
    assert!(!store.status().host_playing, "停止播放必须如实回落");
    // 而"见过上下文"是**单调**的：它描述历史，不描述此刻。
    assert!(store.status().saw_context);
}

/// **录完之后仍武装、宿主又开始播放 ⇒ 不再算"录制中"。**
///
/// 【为什么这条是"永远直通"的一条根因】`is_recording()` 此前用
/// `capture_started || host_playing`。录完不按停止是常态，而宿主一播放
/// `host_playing` 立刻为真 ⇒ 整次播放都判成"录制中" ⇒ 输出仲裁走直通，
/// **压过已经合成好的处理结果**。用户听到的一直是宿主原声。
///
/// 【为什么 in-place 保护没丢】只在捕获真的往素材里写时才需要直通，而那正是
/// `capture_started` 的语义（`on_block` 在 `!playing` 时一个样本都不写）。
///
/// **录完并停止之后，宿主再播放不再是"录制中"。**
///
/// 【为什么钉这一条】"处理结果被直通压过"的一个怀疑对象是"录完没按停止 ⇒
/// `armed` 留着 ⇒ 下次播放整段被判成录制中"。实测不成立：`stop()` 会清 `armed`
/// （`cancel` / `clear` / 捕获自己停下时同样），所以那个状态根本不存在。
/// 把结论钉成用例，免得以后有人再按这个假设去改 `is_recording`。
#[test]
fn stopping_recording_releases_the_output_to_the_result_again() {
    let store = store();
    let samples: &'static [f32] = Box::leak(vec![0.25_f32; 4096].into_boxed_slice());
    store.start().unwrap();
    store.on_block(InputBlock {
        start: 0,
        frames: 4096,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    assert!(store.is_recording(), "真的在写 ⇒ 录制中");
    store.stop().unwrap();
    // 宿主仍在播（用户录完直接继续播放试听）。
    store.observe(&InputBlock {
        start: 999_999,
        frames: 16,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    assert!(store.host_playing(), "前提：宿主确实在播");
    assert!(
        !store.is_recording(),
        "停止之后必须把播放权交还给处理结果 —— armed 已被 `stop()` 清掉"
    );
}

/// 未录制时 `on_block` 完全不动状态（音频线程上的零成本早退）。
#[test]
fn an_unarmed_store_does_nothing_on_a_block() {
    let store = store();
    let samples: &'static [f32] = Box::leak(vec![0.1_f32; 256].into_boxed_slice());
    assert_eq!(
        store.on_block(InputBlock {
            start: 0,
            frames: 256,
            sample_rate: 48_000.0,
            planes: [Some(samples), None],
            playing: true,
        }),
        CaptureBlockOutcome::Idle
    );
    assert_eq!(store.status().take_count, 0);
}

/// 选项被夹到合法区间：一个笔误不该变成 0 秒或 1e9 秒。
///
/// 【为什么 0 要单独断言】`0` 是"不限"的哨兵值，而负数必须退回最小值 ——
/// 两者混起来会让一个笔误悄悄把上限关掉（"不限"= 进程预算的敌人）。
#[test]
fn options_are_clamped_to_a_usable_range() {
    let store = CaptureStore::default();
    store.set_options(CaptureOptions {
        max_duration_sec: -5.0,
        segment_sec: 1e9,
        monitor: false,
        outside_passthrough: false,
    });
    let options = store.options();
    assert!(
        options.max_duration_sec >= 1.0,
        "负数（笔误）必须退回一个可用上限，不能变成 0 = 不限"
    );
    // 非有限值必须退回产品默认值，绝不能变成 1 秒的假上限。
    store.set_options(CaptureOptions {
        max_duration_sec: f64::NAN,
        ..options
    });
    assert_eq!(
        store.options().max_duration_sec,
        DEFAULT_MAX_DURATION_SEC,
        "笔误兜底必须落在产品默认值，不能把录制砍成 1 秒"
    );
    assert!(options.segment_sec <= 60.0);
    assert!(!options.monitor);
    assert!(!options.outside_passthrough);
    // 恰好 0 = 不限：它是用户的真实选择，必须被保留。
    store.set_options(CaptureOptions {
        max_duration_sec: 0.0,
        ..options
    });
    assert_eq!(
        store.options().max_duration_sec,
        0.0,
        "0 必须原样保留为不限"
    );
    // 超大的值仍被夹到上限。
    store.set_options(CaptureOptions {
        max_duration_sec: 1e9,
        ..options
    });
    assert!(store.options().max_duration_sec <= 3600.0);
}

/// 临时目录（每个用例一个）。
fn temp_dir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("hfs-xfer-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn captured_segment() -> Segment {
    Segment {
        origin: 0,
        sample_rate: 48_000,
        planes: vec![vec![0.4_f32; 512], vec![0.4_f32; 512]],
        filled: 512,
        loss: crate::recorder::SegmentLoss::First,
        loop_start: None,
        loop_end: None,
        pass_id: 0,
        source_key: None,
        peak: [0.4; 2],
        closed: ClosedReason::Stopped,
        coverage: std::array::from_fn(|_| 0..0),
        coverage_len: 0,
        coverage_overrun: false,
        _reservation: None,
    }
}

/// 一个带循环区域身份的段（模拟 capture 在回卷时写下的几何）。
fn loop_segment(origin: i64, values: &[f32], loop_start: i64, loop_end: i64) -> Segment {
    Segment {
        origin,
        sample_rate: 48_000,
        planes: vec![values.to_vec(), values.to_vec()],
        filled: values.len(),
        loss: crate::recorder::SegmentLoss::First,
        loop_start: Some(loop_start),
        loop_end: Some(loop_end),
        pass_id: 0,
        source_key: None,
        peak: [0.0; 2],
        closed: ClosedReason::Stopped,
        coverage: std::array::from_fn(|_| 0..0),
        coverage_len: 0,
        coverage_overrun: false,
        _reservation: None,
    }
}

fn take_with(id: u64, segments: Vec<Segment>) -> CaptureTake {
    let content_hash = sidecar::content_hash(&segments);
    CaptureTake {
        id,
        epoch: 1,
        sample_rate: 48_000,
        content_id: content_id_for_hash(&content_hash),
        content_hash,
        summary: timeline::TimelineSummary::default(),
        segments,
        pre_roll_frames: 0,
        sidecar: None,
    }
}

/// **FL 形状：两圈循环在 store 层只产生 1 个 Clip 与 1 份合成源。**
#[test]
fn a_loop_recording_exposes_one_clip_and_one_composite_source() {
    let store = store();
    *store.takes.lock_or_recover() = vec![take_with(
        1,
        vec![
            loop_segment(0, &[1.0; 100], 0, 100),
            loop_segment(0, &[2.0; 40], 0, 100),
        ],
    )];
    store.bump_revision();

    let (timeline, regions, sources) = store.render_input().expect("有素材");
    assert_eq!(timeline.clips.len(), 1, "同一个循环区域只应有一个 Clip");
    assert_eq!(regions.len(), 1);
    assert_eq!(sources.len(), 1, "被合成消费的普通带不应再发布");
    assert!(sources.contains_key("capture://loop/0/100"));

    let (session, session_sources) = store.session_timeline();
    assert_eq!(session.clips.len(), 1);
    assert_eq!(session_sources.len(), 1);
    // 状态栏读的是同一份投影摘要：2 圈必须显示成 1 个 Clip。
    assert_eq!(store.material_summary().expect("有素材").clips, 1);

    // 原始磁带：长度 = 区域长度，前 40 帧来自第二圈、其余来自第一圈。
    let raw = store.raw_tape().expect("有素材就有原始带");
    assert_eq!(raw.left.len(), 100);
    assert_eq!(&raw.left[..40], &[2.0; 40]);
    assert_eq!(&raw.left[40..], &[1.0; 60]);
}

/// **合成源的内容指纹必须随新一圈变化，否则分析缓存会命中旧结果。**
#[test]
fn a_new_loop_pass_changes_the_composite_source_fingerprint() {
    let store = store();
    // 两圈完整的第一版：已经形成合成源（单段不会合成）。
    *store.takes.lock_or_recover() = vec![take_with(
        1,
        vec![
            loop_segment(0, &[1.0; 100], 0, 100),
            loop_segment(0, &[1.0; 100], 0, 100),
        ],
    )];
    store.bump_revision();
    let before = store
        .content_fingerprints()
        .get("capture://loop/0/100")
        .copied()
        .expect("合成源必须有指纹");

    // 再录一圈：同一区域、只录了开头 40 帧，但内容不同（2.0）。
    store
        .takes
        .lock_or_recover()
        .push(take_with(2, vec![loop_segment(0, &[2.0; 40], 0, 100)]));
    store.bump_revision();
    let after = store
        .content_fingerprints()
        .get("capture://loop/0/100")
        .copied()
        .expect("合成源必须有指纹");
    assert_ne!(before, after, "合成 PCM 变了，缓存键必须变");
}

/// **普通 take 的指纹只由内容决定，跨 take 号复用。**
#[test]
fn the_content_fingerprint_of_a_plain_take_is_content_addressed() {
    let first = take_with(1, vec![captured_segment()]);
    let second = take_with(99, vec![captured_segment()]);
    let first_stamp = content_fingerprint_of_take(&first);
    let second_stamp = content_fingerprint_of_take(&second);
    assert_eq!(
        first_stamp, second_stamp,
        "同内容不同 take 号必须命中同一指纹"
    );
    let mut changed = captured_segment();
    changed.planes[0][0] = 0.9;
    let changed_stamp = content_fingerprint_of_take(&take_with(1, vec![changed]));
    assert_ne!(first_stamp, changed_stamp);
}

/// **重启后录音仍在**：清单指向 sidecar，恢复后能直接渲染。
///
/// 【为什么这是持久化的唯一验收】落盘的价值全在"下次打开还在"。只测"写了文件"
/// 是不够的 —— 恢复路径要能把段读回来、重建成时间线、并让 `has_material` 为真，
/// 否则用户看到的是一个空面板加一个存在于磁盘上的文件。
#[test]
fn a_manifest_restores_takes_from_their_sidecars() {
    let dir = temp_dir();
    let path = sidecar::write(&dir, 5, &[captured_segment()]).unwrap();
    let manifest = serde_json::json!({
        "version": 1,
        "takes": [{ "id": 5, "sidecar": path.to_string_lossy(), "active": true }],
    });
    let store = CaptureStore::default();
    store.note_project_rate(48_000.0);
    store.restore_manifest(&manifest).unwrap();
    assert_eq!(store.status().take_count, 1);
    assert_eq!(store.latest_take(), Some(5));
    assert!(store.has_material(), "恢复之后必须立刻可渲染");
    let (timeline, regions, sources) = store.render_input().expect("恢复的 take 应当可用");
    assert_eq!(timeline.clips.len(), 1);
    assert_eq!(regions.len(), 1);
    assert_eq!(sources.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 一个 sidecar 不见了**只跳过它**，其余 take 照常恢复。
///
/// 【为什么逐条降级】用户可能清了缓存、或把工程拷到了另一台机器。一条缺失不该
/// 让整份清单失败 —— 那会把"少了一条录音"变成"所有录音都没了"。
#[test]
fn a_missing_sidecar_is_skipped_without_losing_the_other_takes() {
    let dir = temp_dir();
    let present = sidecar::write(&dir, 1, &[captured_segment()]).unwrap();
    let manifest = serde_json::json!({
        "version": 1,
        "takes": [
            { "id": 1, "sidecar": present.to_string_lossy(), "active": true },
            { "id": 2, "sidecar": dir.join("gone.hfx").to_string_lossy(), "active": false },
        ],
    });
    let store = CaptureStore::default();
    store.restore_manifest(&manifest).unwrap();
    assert_eq!(store.status().take_count, 1, "只有存在的那个 take 被恢复");
    assert_eq!(store.latest_take(), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// **清单里有、本地没有的音频必须被报出来**，而且带着录制时的几何。
///
/// 【为什么这条是迁移场景的核心】sidecar 落在本地缓存目录，清单随宿主工程走。
/// 用户把工程拷到另一台机器时音频不会跟过去 —— 若只是 `log::warn!` 然后跳过，
/// 用户看到的是"参数还在、声音没了"，且完全不知道发生了什么。清单里记的
/// `frames` / `startSec` 是**唯一**还能说明"丢了多久、从哪开始"的信息，
/// 因为文件已经不在了。
#[test]
fn a_manifest_entry_whose_sidecar_is_gone_is_reported_not_just_logged() {
    let dir = temp_dir();
    let manifest = serde_json::json!({
        "version": 1,
        "takes": [{
            "id": 3,
            "sidecar": dir.join("moved-to-another-machine.hfscap").to_string_lossy(),
            "active": true,
            "sampleRate": 48_000,
            "frames": 96_000,
            "startSec": 1.5,
            "endSec": 3.5,
        }],
    });
    let store = CaptureStore::default();
    store.restore_manifest(&manifest).unwrap();

    assert_eq!(store.status().take_count, 0, "文件不在 ⇒ 没有 take 可恢复");
    let missing = store.missing_captures();
    assert_eq!(missing.len(), 1, "缺失必须被记下来，而不是只写一行日志");
    assert_eq!(missing[0].id, 3);
    assert_eq!(
        missing[0].frames, 96_000,
        "帧数来自清单（文件没了就问不到了）"
    );
    assert_eq!(missing[0].sample_rate, 48_000);
    assert_eq!(missing[0].start_sec, Some(1.5));
    assert_eq!(missing[0].end_sec, Some(3.5));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 全部恢复成功时不得留下"缺失"记录（否则界面会一直报警）。
#[test]
fn a_clean_restore_reports_no_missing_captures() {
    let dir = temp_dir();
    let path = sidecar::write(&dir, 4, &[captured_segment()]).unwrap();
    let manifest = serde_json::json!({
        "version": 1,
        "takes": [{ "id": 4, "sidecar": path.to_string_lossy(), "active": true }],
    });
    let store = CaptureStore::default();
    store.restore_manifest(&manifest).unwrap();
    assert!(store.missing_captures().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 恢复后新录的 take 不能复用已存在的号（否则会覆盖一个已有的 sidecar 文件）。
#[test]
fn restoring_bumps_the_take_id_allocator_past_the_restored_ids() {
    let dir = temp_dir();
    let path = sidecar::write(&dir, 9, &[captured_segment()]).unwrap();
    let manifest = serde_json::json!({
        "version": 1,
        "takes": [{ "id": 9, "sidecar": path.to_string_lossy(), "active": true }],
    });
    let store = CaptureStore::default();
    store.note_project_rate(48_000.0);
    store.restore_manifest(&manifest).unwrap();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.3_f32; 256].into_boxed_slice());
    store.on_block(InputBlock {
        start: 0,
        frames: 256,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    let id = store.stop().unwrap();
    assert!(id > 9, "新 take 号必须跳过已恢复的 9，实际 {id}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 清单为空或形状不对时不报错（老工程里根本没有这一段）。
#[test]
fn an_empty_or_absent_manifest_is_not_an_error() {
    let store = CaptureStore::default();
    assert!(store.restore_manifest(&serde_json::json!({})).is_ok());
    assert!(store
        .restore_manifest(&serde_json::json!({ "version": 1, "takes": [] }))
        .is_ok());
    assert_eq!(store.status().take_count, 0);
}

/// 合成的播放区间必须与片段的源窗自洽（否则下游几何校验会拒绝整份）。
#[test]
fn synthesized_regions_describe_the_clips_exactly() {
    let store = store();
    store.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.3_f32; 2048].into_boxed_slice());
    for index in 0..3_i64 {
        store.on_block(InputBlock {
            start: index * 2048,
            frames: 2048,
            sample_rate: 48_000.0,
            planes: [Some(samples), Some(samples)],
            playing: true,
        });
    }
    store.stop().unwrap();
    let (timeline, regions, sources) = store.render_input().unwrap();
    assert_eq!(regions.len(), timeline.clips.len());
    for (region, clip) in regions.iter().zip(&timeline.clips) {
        assert!((region.start_in_playback_time - clip.start_sec).abs() < 1e-9);
        assert!((region.duration_in_playback_time - clip.length_sec).abs() < 1e-9);
        // 1:1：修改域长度 == 播放域长度。
        assert!(
            (region.duration_in_modification_time - region.duration_in_playback_time).abs() < 1e-9
        );
        assert!(
            sources.contains_key(&region.audio_source_persistent_id),
            "区间引用的源必须存在，否则渲染整份失败"
        );
    }
}
