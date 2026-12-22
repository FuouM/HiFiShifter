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
/// Gate clearing must fade to zero, not step (`apply_gate_fade_out` fills the whole block itself).
#[test]
fn the_emit_gate_fades_to_zero_instead_of_stepping() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    // Block length 8 (< 64): the gate must fade to zero within this block.
    let frames = 8;
    let mut left = [1.0_f32; 8];
    let mut right = [1.0_f32; 8];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // Set the tail to steady full scale directly (a first block would leave a rising fade-in ramp).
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

/// Two consecutive gate fade-outs: the second must start from zero (no replay of a frozen tail,
/// which made a hum at block-length period).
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
    // Second block: the tail was cleared, so the whole block must be zero.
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

/// A block length change is not a content change (VEGAS alternates 1200/848; identical content must
/// still count as repeated).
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
/// Prefetch blocks are not muted by `kPlaying == 0` (bound instances too; REAPER caches them);
/// the realtime stream keeps "silent when stopped".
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

/// A realtime block whose position advances must not be zeroed for lack of `kPlaying` (the two
/// criteria are ORed; hosts report `kPlaying == 0` on scrub / loop wrap yet play those blocks).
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
    // The same block with the position pinned (a stopped cursor rewriting) must still be muted:
    // the hum shape, not new content.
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

/// The snapshot readiness probe must check the publisher actually read (`snapshot_index_for_rate`).
#[test]
fn the_snapshot_readiness_probe_uses_the_publisher_that_is_read() {
    let owner = insert_owner(); // setup_rate = 48 kHz
    assert_eq!(owner.snapshot_index_for_rate(48_000.0), 1);
    // Publish only the 44.1 kHz one: a 48 kHz project reads index 1 and must report "not ready".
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

/// A restore failure must become a readable state, not a log line.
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

/// The first snapshot publication of an ARA instance must change the output token (de-click).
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

/// `[capture] ctx` must report the time fields the host gave faithfully: the hard fact when
/// investigating start windows / pinned positions.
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

/// The counter has no budget: with a frozen host position and flowing audio the position keeps
/// advancing (offline preview, process mode 2: `kPlaying` 0 and a fixed `projectTimeSamples`; the
/// old 1-second budgets cut the capture at exactly 1.000 s). Changing content means time is moving.
#[test]
fn the_counter_is_not_budgeted() {
    let owner = insert_owner();
    let stream = ProcessStream::Offline;
    let rate = 48_000.0_f64;
    let frames = 512_usize;
    // The first block only establishes the content fingerprint baseline (as in production:
    // `note_activity` runs before geometry).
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
    // 3 seconds (about 282 blocks): far beyond the old two 1-second budgets.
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

/// With real playback (`kPlaying` true) the counter is not limited by the start window.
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

/// Re-publishing the same content must not count as a source switch (the token encodes content,
/// not the publish count).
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

/// When content really changed the token must change (guard of the previous case: "no seam" must
/// not become "never a seam").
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

/// During diagnostics (benchmark / warm-up) realtime output is silent while offline rendering is
/// unaffected (offline streams are never gated by `diagnostics_busy`).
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

/// Event FX domain switch: the first segment's absolute position shifts wholly to the event-local
/// domain without starting another pass.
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
