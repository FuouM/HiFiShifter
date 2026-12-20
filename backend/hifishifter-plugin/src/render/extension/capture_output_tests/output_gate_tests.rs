use super::*;

/// **T18: an identity mismatch during restore is pending, not a failure.**
///
/// Why this matters to the user: when a project is reopened the host's graph may not be
/// rebuilt yet, so the saved track identities cannot be matched. That used to be reported as
/// "the saved parameters could not be read back" - a terminal-sounding message that sends the
/// user looking for settings that would have come back on the next edit anyway.
///
/// The strict reconcile contract is untouched (guessing an owner would attach parameters to
/// the wrong track); only how its failure is classified changed.
#[test]
fn an_identity_mismatch_during_restore_is_reported_as_pending() {
    // The three identity errors `state_channel` can produce.
    for message in [
        "ARA edit identity missing; cannot restore by session track number",
        "ARA edit identity missing or ambiguous in rebuilt host graph",
        "ARA saved edit identities are ambiguous; multiple records target one host track",
    ] {
        assert_eq!(
            ExtensionOwner::classify_restore_identity_error(message),
            RestoreIdentityVerdict::AwaitingHostGraph,
            "a missing host identity is a 'not rebuilt yet' case: {message}"
        );
    }
    // Everything else stays fatal - a broken archive must still be reported as such.
    for message in ["edit revision exhausted", "unsupported state version"] {
        assert_eq!(
            ExtensionOwner::classify_restore_identity_error(message),
            RestoreIdentityVerdict::Fatal,
            "{message}"
        );
    }
}
/// **门控清零必须是"淡到零"，而不是阶跃到零。**
///
/// 【为什么这是问题一的直接回归】`vst3.rs` 曾在门控分支里"先去咔、再
/// `clear_outputs`"：去咔把前 64 帧写好，紧接着的清零又把它们抹掉 —— 输出仍然是
/// 一次纯阶跃。`apply_gate_fade_out` 自己写满整块，调用方因此不再清零。
#[test]
fn the_emit_gate_fades_to_zero_instead_of_stepping() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    // 块长 8（< 64）：门控必须在**本块内**淡到零，不能把非零尾巴留下。
    let frames = 8;
    let mut left = [1.0_f32; 8];
    let mut right = [1.0_f32; 8];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // 直接把"上一块输出的尾巴"置成满幅。
    //
    // 【为什么不再先跑一块】首块是**我们算出来的内容**时会按
    // `OUTPUT_FIRST_BLOCK_FADE_FRAMES`（5 ms = 240 帧）淡入，而本用例的块长是 8 帧
    // —— 淡化会横跨 30 块，尾巴里存的是那条上升斜坡。用它去验"淡出单调下降"没有
    // 意义（斜坡上升 × 增益下降，结果不单调）。这里要验的是**门控淡出**本身，
    // 所以尾巴直接置成稳态满幅。
    for channel in 0..2 {
        for index in 0..super::DECLICK_HISTORY_FRAMES {
            owner.declick[stream.index()].tail[channel][index]
                .store(1.0_f32.to_bits(), std::sync::atomic::Ordering::Relaxed);
        }
    }
    let _ = &mut bus;
    left.fill(1.0);
    right.fill(1.0);
    unsafe {
        owner.apply_gate_fade_out(stream, &mut crate::audio_abi::output_bus(&mut bus), frames)
    };
    assert!(
        left[0] > 0.0 && left[0] < 1.0,
        "首帧必须是上一块尾巴的淡出起点（实测 {}）",
        left[0]
    );
    assert!(
        left[0] > left[1] && left[1] > left[2],
        "淡出必须单调下降（实测 {:?}）",
        &left[..4]
    );
    assert_eq!(left[frames - 1], 0.0, "块内必须精确落到零");
}

/// **连续两次门控淡出，第二次必须从零开始（不得重放冻结的尾巴）。**
///
/// 【为什么这是那个"嗡鸣"的判据】`apply_gate_fade_out` 读的是尾巴里**最新**的那
/// `fade` 帧（`DECLICK_HISTORY_FRAMES - fade ..`），而它此前只清**最旧**的 64 帧
/// （`0..OUTPUT_DECLICK_FRAMES`）。于是第二块起，同一段冻结的尾巴被反复读出、反复
/// 淡出：周期 = 块长（848 帧 ≈ 18 ms），听感是约 57 Hz 的嗡鸣，而 `any_signal`
/// 恒为真还让宿主以为这一块有内容。
#[test]
fn the_gate_fade_clears_the_newest_tail() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let frames = 8;
    for channel in 0..2 {
        for index in 0..super::DECLICK_HISTORY_FRAMES {
            owner.declick[stream.index()].tail[channel][index]
                .store(1.0_f32.to_bits(), std::sync::atomic::Ordering::Relaxed);
        }
    }
    let mut left = [1.0_f32; 8];
    let mut right = [1.0_f32; 8];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    unsafe {
        owner.apply_gate_fade_out(stream, &mut crate::audio_abi::output_bus(&mut bus), frames)
    };
    assert!(left[0] > 0.0, "第一块应当从上一块的尾巴淡出");
    // 第二块：尾巴已经被清零，所以整块必须是零（而不是同一段尾巴再淡一次）。
    left.fill(1.0);
    right.fill(1.0);
    unsafe {
        owner.apply_gate_fade_out(stream, &mut crate::audio_abi::output_bus(&mut bus), frames)
    };
    assert!(
        left.iter().all(|value| *value == 0.0),
        "第二次门控必须输出纯零（旧实现会重放同一段冻结的尾巴）：{:?}",
        &left[..]
    );
    assert_eq!(bus.silence_flags, 3, "全零时如实报静音位");
}

/// **块长变化不算内容变化。**
///
/// 【为什么这是重复抑制失效的直接原因】`block_activity_hash` 把块长拌进了指纹，
/// 而 `allow_output_for` 的重复判据又要求块长**完全相等**。VEGAS 的块长在
/// 1200/848 之间交替（日志实测），于是同一份内容被判成"在变"、`same` 每块为假、
/// 停播时每块都被当成新内容放行。
#[test]
fn a_block_length_change_is_not_a_content_change() {
    let samples: &'static [f32] = Box::leak(vec![0.25_f32; 1200].into_boxed_slice());
    let long = hifishifter_capture::recorder::InputBlock {
        start: 0,
        frames: 1200,
        sample_rate: 48_000.0,
        planes: [Some(&samples[..1200]), Some(&samples[..1200])],
        playing: true,
    };
    let short = hifishifter_capture::recorder::InputBlock {
        start: 0,
        frames: 848,
        sample_rate: 48_000.0,
        planes: [Some(&samples[..848]), Some(&samples[..848])],
        playing: true,
    };
    let owner = insert_owner();
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    geometry.note_activity(block_fingerprint(&long).0);
    geometry.note_activity(block_fingerprint(&short).0);
    assert_eq!(
        geometry
            .unchanged_run
            .load(std::sync::atomic::Ordering::Acquire),
        1,
        "同一份内容换个块长仍然是同一份内容"
    );
}
/// **预取块不因 `kPlaying == 0` 被静音（bound 实例同样适用）。**
///
/// 【为什么必须覆盖 bound】REAPER 的 ARA 播放渲染器就在预取流上工作；它会把输出
/// 缓存下来稍后播放。按 `kPlaying` 清零等于往缓存里写静音 —— 用户听到的是
/// "有概率完全没声音"。实时流仍保持"停播即静音"。
#[test]
fn a_bound_instance_does_not_silence_a_prefetch_block_without_k_playing() {
    let owner = insert_owner();
    owner.roles.store(
        ara2_bridge::plugin::ExtensionRoles::PLAYBACK_RENDERER.bits(),
        std::sync::atomic::Ordering::Release,
    );
    let prefetch = BlockEvidence {
        stream: ProcessStream::Prefetch,
        position: 0,
        frames: 512,
        playing: false,
        recording: false,
        playing_rising: false,
        recording_rising: false,
        phase: TransportPhase::Resting,
        had_previous: true,
        allow_output: false,
        start_window: false,
        repeated_nonzero: false,
        cycle_wrap: false,
        rebase_frames: 0,
        split: BlockSplit::whole(0, 512),
        capture_epoch: 1,
        processing: 0,
        transport_active: true,
        transport_paused: false,
        ..Default::default()
    };
    assert!(
        owner.capture_should_emit(Some(prefetch), false),
        "预取输出稍后才被播放，不能因为此刻 kPlaying=0 被清空"
    );
    let realtime = BlockEvidence {
        stream: ProcessStream::Realtime,
        ..prefetch
    };
    assert!(
        !owner.capture_should_emit(Some(realtime), false),
        "实时流的光标重复块仍然必须静音"
    );
    assert!(
        owner.capture_should_emit(Some(realtime), true),
        "真实播放时实时流照常出声"
    );
}

/// **位置在推进的实时块，不能因为 `kPlaying` 缺席被整块清零。**
///
/// 【为什么这是"每隔一小会儿一个静音断点"的回归】bound（ARA）实例的实时流此前只读
/// `kPlaying`。宿主会在预取 / 擦洗 / 循环折返上合法地报 `kPlaying == 0`，而那些块
/// **照样会被播出来** —— 于是每一块被误判的块都被 `apply_gate_fade_out` 写满整块零。
/// 位置判据（`allow_output`）本来就只认"这一块是不是新内容"，两者取或之后，只有
/// "既没有播放位、位置也不推进"才会静音。
#[test]
fn a_bound_instance_emits_a_rolling_block_without_k_playing() {
    let owner = insert_owner();
    owner.roles.store(
        ara2_bridge::plugin::ExtensionRoles::PLAYBACK_RENDERER.bits(),
        std::sync::atomic::Ordering::Release,
    );
    let rolling = BlockEvidence {
        stream: ProcessStream::Realtime,
        position: 48_000,
        frames: 512,
        playing: false,
        phase: TransportPhase::Rolling,
        had_previous: true,
        allow_output: true,
        split: BlockSplit::whole(48_000, 512),
        capture_epoch: 1,
        transport_active: true,
        ..Default::default()
    };
    assert!(
        owner.capture_should_emit(Some(rolling), false),
        "位置在推进就是新内容：播放位缺席不能把它清成零"
    );
    // 同一块但位置钉住（停播光标反复重写）仍然必须静音 —— 那是嗡鸣形态，不是新内容。
    let pinned = BlockEvidence {
        position: 48_000,
        phase: TransportPhase::Resting,
        allow_output: false,
        ..rolling
    };
    assert!(
        !owner.capture_should_emit(Some(pinned), false),
        "既没有播放位、位置也不推进 ⇒ 停播光标处的重复块必须静音"
    );
}

/// **快照就绪探测必须查"实际会被读取的那一份"。**
///
/// 【为什么是 48 kHz】`snapshot_index_for_rate` 对 48 kHz 及倍率返回 1。此前
/// `capture_stage` 固定查 `snapshots[0]`，于是"48 kHz 那份还没就绪"会被判成
/// 就绪 ⇒ `layered == false` ⇒ 预清后逐样本写零。
#[test]
fn the_snapshot_readiness_probe_uses_the_publisher_that_is_read() {
    let owner = insert_owner(); // setup_rate = 48 kHz
    assert_eq!(owner.snapshot_index_for_rate(48_000.0), 1);
    // 只发布 44.1 kHz 那一份：48 kHz 工程实际读的是索引 1，必须报"未就绪"。
    owner.snapshots[0]
        .publish(crate::render::snapshot::PlaybackSnapshot {
            sample_rate: 44_100,
            origin_sample: 0,
            left: vec![0.1, 0.2],
            right: vec![0.1, 0.2],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    assert!(
        !owner.processed_snapshot_ready(),
        "48 kHz 工程读索引 1，索引 0 就绪不等于实际发布器就绪"
    );
    owner.set_setup_sample_rate(44_100.0);
    assert!(
        owner.processed_snapshot_ready(),
        "44.1 kHz 工程读索引 0，就绪探测必须跟着 setup 率走"
    );
}

/// **恢复失败必须变成可读状态，而不是一行日志。**
#[test]
fn a_failed_restore_is_reported_not_swallowed() {
    let owner = insert_owner();
    assert!(!owner.restore_failed(), "从未恢复过时不是失败");
    owner.note_restore_pending();
    assert!(!owner.restore_failed(), "待恢复不是故障");
    owner.note_restore_failed("fade ownership metadata pending");
    assert!(owner.restore_failed());
    let (status, error, applied) = owner.restore_report();
    assert_eq!(status, super::RESTORE_FAILED);
    assert_eq!(error.as_deref(), Some("fade ownership metadata pending"));
    assert_eq!(applied, 0, "失败不能计入已应用");
}

/// **ARA 实例首次发布快照必须改变输出 token。**
///
/// 【为什么是问题一的 ARA 版本】bound 实例的仲裁恒为 `Untouched`；token 只含"种类"
/// 时，快照从无到有（此前逐样本写零）不会触发去咔，用户听到的是从零到有声的硬切。
#[test]
fn an_ara_snapshot_publish_changes_the_output_token() {
    let owner = insert_owner();
    let before = owner.output_token_for(CaptureOutput::Untouched);
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    let after = owner.output_token_for(CaptureOutput::Untouched);
    assert_ne!(
        before, after,
        "快照发布必须改变 token，否则 ARA 的接缝拿不到 1.3 ms 淡化"
    );
}

/// **[capture] ctx 必须把宿主给的时间字段如实报出来。**
///
/// 【为什么这条要有】排查"起播窗口/位置钉住"时唯一的硬事实是**宿主到底给了什么**。
/// 这一行此前根本不存在，于是每一轮都只能靠"用户再听一遍"猜是哪一种形状。
#[test]
fn the_context_line_reports_the_host_time_fields() {
    let owner = insert_owner();
    owner.init_block_trace();
    let time = super::StreamTime {
        continuous: Some(4_200),
        music: None,
        tempo: None,
        cycle_active: false,
        cycle_valid: false,
        cycle_start_music: 0.0,
        cycle_end_music: 0.0,
    };
    owner.note_block_trace(
        crate::audio_abi::PROCESS_CONTEXT_PLAYING,
        0,
        ProcessStream::Realtime,
        4_096,
        4_096,
        512,
        true,
        TransportPhase::Rolling,
        true,
        false,
        1,
        true,
        true,
        hifishifter_capture::store::CaptureBlockOutcome::Capturing.code(),
        true,
        time,
        48_000.0,
        false,
    );
    let line = owner
        .block_trace
        .get()
        .and_then(|ring| ring.last_context_line())
        .expect("必须能格式化出一行 ctx");
    assert!(line.starts_with("[capture] ctx:"), "{line}");
    assert!(line.contains("raw=4096"), "宿主报的位置必须出现：{line}");
    assert!(
        line.contains("cont=4200(valid)"),
        "continuous 必须带 valid 标记：{line}"
    );
    assert!(
        line.contains("music=0(absent)"),
        "没有 music 时必须明确写 absent，而不是写一个 0：{line}"
    );
    assert!(line.contains("rate=48000"), "{line}");
    assert!(line.contains("counted=0"), "{line}");
}

/// **计数器没有预算：宿主位置冻结、但音频在流动时，位置必须一直前进。**
///
/// 【这是问题 2 的正面验收】非实时事件 FX 的**离线预览**（process mode 2）里，宿主 `kPlaying` 恒为 0、
/// `projectTimeSamples` 恒为 7.375 s，唯一能推进位置的只有计数器。旧实现给它两笔
/// 各 1 秒的预算（`advance_limit` / `activity_budget`），于是捕获在**恰好 1.000 秒**
/// 处被切断：日志里 `counted_blocks=40 counted_frames=48000`（40 × 1200 = 48000），
/// 随后位置弹回锚点并永久钉住 —— 用户听到的是 25 ms 一段的无限重复。
///
/// 【为什么这一条与下一条并不矛盾】下一条钉的是"逐块完全相同的**非零**内容"（FL
/// Studio 的停播形状）。两者的区别是**事实**：内容在变 ⇒ 时间在走；内容逐块相同
/// ⇒ 时间没走。预算把这两件事混成了一个与宿主无关的秒数。
#[test]
fn the_counter_is_not_budgeted() {
    let owner = insert_owner();
    let stream = ProcessStream::Offline;
    let rate = 48_000.0_f64;
    let frames = 512_usize;
    // 第一块只建立内容指纹的基线（生产路径同样如此：`note_activity` 在几何之前调用）。
    owner.streams[stream.index()].note_activity(0xDEAD_BEEF);
    owner.streams[stream.index()].note_block_silence(false);
    let first = owner.note_stream_geometry(
        stream,
        1_000,
        frames,
        rate,
        StreamTime::default(),
        true,
        false,
        false,
    );
    assert_eq!(first.position, 1_000, "起播块的位置就是宿主报的那个");
    let mut last = first.position;
    // 3 秒（约 282 块）：远超旧实现那两笔 1 秒预算。
    let blocks = (rate * 3.0 / frames as f64) as u64;
    for index in 0..blocks {
        owner.streams[stream.index()].note_activity(index);
        owner.streams[stream.index()].note_block_silence(false);
        let block = owner.note_stream_geometry(
            stream,
            1_000,
            frames,
            rate,
            StreamTime::default(),
            false,
            false,
            false,
        );
        assert_eq!(
            block.position,
            last + frames as i64,
            "第 {index} 块必须紧接上一块（宿主位置冻结 + 内容在流动 ⇒ 计数器就是权威）"
        );
        last = block.position;
    }
    assert_eq!(
        last - 1_000,
        (blocks * frames as u64) as i64,
        "整段 3 秒都必须被数出来，一个块都不能少"
    );
    let geometry = &owner.streams[stream.index()];
    assert_eq!(
        geometry.counted_frames.load(Ordering::Acquire),
        blocks * frames as u64,
        "计数器的帧数必须一直增长（旧实现卡在 48000）"
    );
    assert_eq!(
        geometry.pass.load(Ordering::Acquire),
        1,
        "一次连续播放只有一个 pass"
    );
}

/// **真实播放（`kPlaying` 为真）时，计数器不受起播窗口限制。**
///
/// 【为什么必须钉住这一条】收紧"内容在流动"这条证据时，最容易顺手把真实播放
/// 一起收掉 —— 那会让宿主位置读数滞后时输出停在原地（听感是持续的卡顿）。
/// `kPlaying` 是这两件事唯一可靠的分界：宿主说 transport 在走，就允许接着数。
#[test]
fn a_rolling_transport_may_keep_advancing_the_counter() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let rate = 48_000.0_f64;
    let frames = 512_usize;
    let cap = (rate * PRE_ROLL_CAP_SEC).round() as i64;
    let mut last = owner.note_stream_geometry(
        stream,
        1_000,
        frames,
        rate,
        StreamTime::default(),
        true,
        false,
        true,
    );
    for index in 0..200_u64 {
        owner.streams[stream.index()].note_activity(index);
        last = owner.note_stream_geometry(
            stream,
            1_000,
            frames,
            rate,
            StreamTime::default(),
            false,
            false,
            true,
        );
    }
    let drifted = last.position - 1_000;
    assert!(
        drifted > cap,
        "transport 在走时计数器必须继续（否则位置读数滞后会让输出卡住）：{drifted} <= {cap}",
    );
}

/// **同一份内容重新发布一次，不得被当成"换源"。**
///
/// 【为什么这是那个周期性"咔"的判据】`output_token` 此前编的是 `generation`
/// （发布次数）。于是同一份素材被重新合成一次（曲线没变、只是版本号动了）就让
/// token 变，`apply_output_declick` 装填一次 64 帧接缝 —— 现场日志里每 0.68 s
/// 一次，`max_step` 最高 0.2264（满幅 23%）。
///
/// 判据必须问**内容**，不是问发布了几次。
#[test]
fn re_publishing_the_same_content_does_not_arm_a_seam() {
    let owner = insert_owner();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    let first = owner.output_token_for(CaptureOutput::Processed);
    let published = owner.snapshots[0].generation();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    assert_ne!(
        owner.snapshots[0].generation(),
        published,
        "夹具必须真的又发布了一次"
    );
    assert_eq!(
        owner.output_token_for(CaptureOutput::Processed),
        first,
        "同一份内容重新发布不是换源：token 必须不变，否则每次都装一次接缝淡化"
    );
}

/// **内容真的变了，token 必须变。** 上一条的防线：别把"不装缝"做成了"永不装缝"。
#[test]
fn publishing_different_content_changes_the_token() {
    let owner = insert_owner();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    let first = owner.output_token_for(CaptureOutput::Processed);
    let changed = || {
        let mut snapshot = processed_snapshot();
        snapshot.left = vec![0.7, 0.2];
        snapshot.right = vec![0.7, 0.2];
        snapshot
    };
    owner.snapshots[0].publish(changed()).unwrap();
    owner.snapshots[1].publish(changed()).unwrap();
    assert_ne!(
        owner.output_token_for(CaptureOutput::Processed),
        first,
        "内容变了就必须换 token，否则真正的换版拿不到去咔"
    );
}

/// **诊断（基准测试 / 预热）进行中，实时输出必须静音，离线渲染不受影响。**
///
/// 【为什么必须有】`diagnostics_busy` 的模块文档一直承诺"插件 process 也消费它"，
/// 但此前全插件 crate 没有任何读点 —— 承诺是假的，用户在插件里跑基准测试时实时
/// 通路照常出声（并且被诊断抢时间片）。这条测试钉住静音判据的两个半边：实时流
/// 受 `diagnostics_busy` 门控，离线流（导出/bounce 的产物）**永远不**受它影响。
#[test]
fn realtime_output_silences_while_a_diagnostic_runs_and_offline_does_not() {
    let realtime = BlockEvidence {
        stream: ProcessStream::Realtime,
        position: 0,
        frames: 512,
        playing: true,
        recording: false,
        playing_rising: false,
        recording_rising: false,
        phase: TransportPhase::Rolling,
        had_previous: false,
        allow_output: true,
        start_window: false,
        repeated_nonzero: false,
        cycle_wrap: false,
        rebase_frames: 0,
        split: BlockSplit::whole(0, 512),
        capture_epoch: 1,
        processing: 0,
        transport_active: true,
        transport_paused: false,
        ..Default::default()
    };
    let offline = BlockEvidence {
        stream: ProcessStream::Offline,
        ..realtime
    };

    assert!(
        !ExtensionOwner::diagnostic_silence_applies(Some(realtime)),
        "没有诊断在跑时，实时输出照常"
    );

    let _busy = hifishifter_kernel::diagnostics_busy::enter("test");
    assert!(
        ExtensionOwner::diagnostic_silence_applies(Some(realtime)),
        "诊断进行中，实时输出必须静音"
    );
    assert!(
        !ExtensionOwner::diagnostic_silence_applies(Some(offline)),
        "离线渲染是产物，不受诊断静音影响"
    );
    assert!(
        !ExtensionOwner::diagnostic_silence_applies(None),
        "没有本块证据的调用（旧测试/退化路径）不参与诊断静音"
    );
    drop(_busy);
    assert!(
        !ExtensionOwner::diagnostic_silence_applies(Some(realtime)),
        "最后一个诊断离开后必须恢复"
    );
}

/// **Event FX 域切换：首段绝对位置必须整体平移到事件本地域，且不另起 pass。**
#[test]
fn event_relative_switch_maps_the_event_start_to_local_zero() {
    let owner = insert_owner();
    let rate = 48_000.0_f64;
    let frames = 512_usize;
    let event_start = 31_091_i64 * 48;
    owner.streams[ProcessStream::Realtime.index()].note_activity(1);
    let first = owner.note_stream_geometry(
        ProcessStream::Realtime,
        event_start,
        frames,
        rate,
        StreamTime::default(),
        true,
        false,
        true,
    );
    assert_eq!(first.position, event_start);
    assert!(first.new_pass);
    owner.streams[ProcessStream::Realtime.index()].note_activity(2);
    let second = owner.note_stream_geometry(
        ProcessStream::Realtime,
        event_start + frames as i64,
        frames,
        rate,
        StreamTime::default(),
        false,
        false,
        true,
    );
    assert_eq!(second.position, event_start + frames as i64);
    owner.streams[ProcessStream::Realtime.index()].note_activity(3);
    let switched = owner.note_stream_geometry(
        ProcessStream::Realtime,
        frames as i64,
        frames,
        rate,
        StreamTime::default(),
        false,
        false,
        true,
    );
    assert_eq!(switched.position, frames as i64, "Event 起点 = 本地 0");
    assert!(!switched.new_pass, "域切换不是新的传输会话");
    assert_eq!(
        switched.rebase_frames,
        -(event_start + frames as i64),
        "整条 take 必须平移 -event_start"
    );
    assert_eq!(switched.timebase, TimebaseKind::EventRelative);
}
