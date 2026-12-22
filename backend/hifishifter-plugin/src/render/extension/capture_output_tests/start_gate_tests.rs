use super::*;

/// Feeds two block positions in audio-thread order; does the guard see the host advancing?
fn transport_running_after(
    owner: &Arc<ExtensionOwner>,
    previous: (i64, usize),
    current: (i64, usize),
) -> bool {
    owner.note_block_position(previous.0, previous.1);
    owner.note_block_position(current.0, current.1);
    owner.capture_transport_running()
}

/// The first block of a start must not be swallowed: one block whose end passes the previous block
/// end proves the timeline is moving.
#[test]
fn the_first_blocks_of_playback_are_not_swallowed() {
    let owner = insert_owner();
    // First block: first appearance of the stream, allowed to sound once.
    owner.note_block_position(0, 480);
    assert!(
        owner.capture_transport_running(),
        "本流第一块必须能出音一次，而不是保守清空"
    );
    // Stopped: the same block repeated, the block end does not move, so clearing is right.
    assert!(
        !transport_running_after(&owner, (0, 480), (0, 480)),
        "位置钉住不动就是在停"
    );
    // Start: the block end advances, so it sounds at once.
    assert!(
        transport_running_after(&owner, (0, 480), (480, 480)),
        "块尾前进就是证据，不得多等一块"
    );
}

/// A long block must count as advancing too (the host may pack the start into one ~1 s block).
#[test]
fn a_single_long_block_at_playback_start_is_not_swallowed() {
    let owner = insert_owner();
    owner.note_block_position(0, 512); // cursor block while stopped
    owner.note_block_position(0, 48_000); // start: the host gives 1 s at once
    assert!(
        owner.capture_transport_running(),
        "一个长块也必须算前进，否则整秒会被清空"
    );
}

/// A backward seek while stopped costs at most one block of audio (pre-render / ASIO Guard blocks
/// look like backward jumps; always judging "stopped" would stutter the start).
#[test]
fn a_backward_seek_costs_at_most_one_block() {
    let owner = insert_owner();
    owner.note_block_position(96_000, 480);
    assert!(
        owner.note_block_position(48_000, 480),
        "块首移动就是推进证据；不能因为方向向后就清掉起播/预渲染块"
    );
    // Later continuous advances are still recognized normally.
    assert!(owner.note_block_position(48_480, 480));
}

/// Dragging the playhead forward once while stopped costs at most one block of audio.
#[test]
fn a_forward_jump_while_stopped_costs_at_most_one_block() {
    let owner = insert_owner();
    // Pinned at 0 for a long time (stopped), then the cursor is dragged to 10 s: one advance.
    owner.note_block_position(0, 480);
    owner.note_block_position(0, 480);
    owner.note_block_position(480_000, 480);
    assert!(owner.capture_transport_running(), "前进一次即算在走");
    // The next block is pinned at the new position: back to silence at once.
    assert!(
        !transport_running_after(&owner, (480_000, 480), (480_000, 480)),
        "钉住不动 = 停播"
    );
}

/// A real stop (position pinned) still clears the output; else a short stretch would hum.
#[test]
fn a_really_stopped_host_is_not_treated_as_running() {
    let owner = insert_owner();
    assert!(
        !transport_running_after(&owner, (96_000, 480), (96_000, 480)),
        "钉住不动 = 停播"
    );
}

/// The guard of an ARA instance is always false: its output semantics come from the ARA path.
#[test]
fn a_bound_ara_instance_keeps_its_output() {
    let (model, owner, _identity) = crate::test_support::fixture();
    assert!(owner.is_bound());
    assert!(
        !transport_running_after(&owner, (0, 48_000), (48_000, 48_000)),
        "绑定的实例必须保持『停播即静音』的既有行为"
    );
    model.session().close();
}

/// An old high-water mark left by stopping/pre-rendering must not suppress the start block: a block
/// head moving to the playhead is an advance at once.
#[test]
fn a_stale_prefetch_position_does_not_suppress_the_start() {
    let owner = insert_owner();
    owner.note_block_position(480_000, 512); // far position left by pre-render / stop
    assert!(
        owner.note_block_position(48_000, 512),
        "块首回到播放头就是推进；不能等播放头越过旧高水位"
    );
}

/// Out-of-order / repeated blocks no longer make the gate flip between clear and not clear.
#[test]
fn out_of_order_blocks_do_not_toggle_the_gate() {
    let owner = insert_owner();
    owner.note_block_position(48_000, 512);
    for (start, frames) in [(48_512, 512), (48_000, 512), (48_512, 512)] {
        assert!(
            owner.note_block_position(start, frames),
            "块首变化就是推进证据；乱序不能把整块清掉"
        );
    }
}

/// While stopped with `kPlaying == 0` and a pinned block head: still judged stopped.
#[test]
fn a_pinned_block_with_the_same_geometry_is_still_stopped() {
    let owner = insert_owner();
    owner.note_block_position(48_000, 512);
    assert!(
        !owner.note_block_position(48_000, 512),
        "同头同长 = 停播证据（唯一的例外是起播第一块，捕获侧用 lookbehind 补）"
    );
}

/// Armed + a start where `kPlaying` lags: output is "recording" at once, not the old result.
#[test]
fn an_armed_lagging_start_does_not_play_the_previous_result() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    owner.capture().start().unwrap();
    // Start: the position advances but the host has not set kPlaying.
    owner.note_block_position(0, 512);
    owner.note_block_position(512, 512);
    owner
        .capture()
        .observe(&hifishifter_capture::recorder::InputBlock {
            start: 512,
            frames: 512,
            sample_rate: 48_000.0,
            planes: [None, None],
            playing: false,
        });
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Recording,
        "位置流在推进 ⇒ 不能再把上一版处理结果盖在新演奏上"
    );
    owner.capture().cancel();
}

/// The first block of a new capture generation listens to the input, never the previous take.
#[test]
fn a_new_capture_epoch_start_block_is_recording_not_the_previous_result() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    owner.capture().start().unwrap();
    let evidence = BlockEvidence {
        stream: ProcessStream::Realtime,
        position: 0,
        frames: 512,
        playing: true,
        recording: false,
        playing_rising: false,
        recording_rising: false,
        phase: TransportPhase::Start,
        had_previous: true,
        allow_output: true,
        start_window: false,
        transport_active: true,
        transport_paused: false,
        repeated_nonzero: false,
        cycle_wrap: false,
        rebase_frames: 0,
        split: BlockSplit::whole(0, 512),
        capture_epoch: owner.capture().capture_epoch(),
        processing: 0,
        ..Default::default()
    };
    assert_eq!(
        owner.capture_output_with(Some(evidence)),
        CaptureOutput::Recording,
        "新世代的第一块必须监听输入，不能读上一张 take 的 processed 快照"
    );
    owner.capture().cancel();
}

/// Armed standby only listens to the input (auditioning an old take belongs to unarmed standby).
#[test]
fn armed_standby_monitors_the_input() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    owner.capture().start().unwrap();
    owner.note_block_position(0, 512);
    assert!(!owner.note_block_position(0, 512), "钉住 = 停播");
    owner
        .capture()
        .observe(&hifishifter_capture::recorder::InputBlock {
            start: 0,
            frames: 512,
            sample_rate: 48_000.0,
            planes: [None, None],
            playing: false,
        });
    assert_eq!(
        owner.capture_output(),
        CaptureOutput::Recording,
        "武装待命必须监听输入；上一张 take 只在未武装时试听"
    );
    owner.capture().cancel();
}

/// Unarmed standby can still audition the previous take's processed result.
#[test]
fn unarmed_standby_auditions_the_previous_result() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    owner.snapshots[0].publish(processed_snapshot()).unwrap();
    owner.snapshots[1].publish(processed_snapshot()).unwrap();
    owner
        .capture_ready_revision
        .store(owner.capture.revision(), Ordering::Release);
    assert!(!owner.capture.is_armed());
    assert_eq!(owner.capture_output(), CaptureOutput::Processed);
}

/// The block-level trace distinguishes a start window where `kPlaying` lags but position advances.
#[test]
fn the_block_trace_records_a_lagging_start() {
    let owner = insert_owner();
    owner.init_block_trace();
    owner.capture().note_project_rate(48_000.0);
    owner.capture().start().unwrap();
    for start in [0_i64, 512] {
        owner.note_block_trace(
            0,
            0,
            ProcessStream::Realtime,
            start,
            start,
            512,
            false,
            TransportPhase::Rolling,
            false,
            false,
            1,
            true,
            true,
            hifishifter_capture::store::CaptureBlockOutcome::NotPlaying.code(),
            false,
            super::StreamTime::default(),
            48_000.0,
            false,
        );
    }
    let diagnostics = owner.block_diagnostics_json(8);
    assert_eq!(diagnostics["blocks_seen"], 2);
    assert_eq!(diagnostics["blocks_flow_without_playing"], 2);
    let trace = diagnostics["trace"].as_array().expect("trace array");
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[0]["start"], 0);
    assert_eq!(trace[0]["playing"], false);
    assert_eq!(trace[0]["flow"], true);
    assert_eq!(trace[1]["start"], 512);
    assert!(owner.take_trace_wanted(), "可疑窗口必须请求一次落盘");
    assert!(!owner.take_trace_wanted(), "同一次窗口不得重复请求");
    owner.capture().cancel();
}

/// A prefetch move must not vouch for a repeated realtime block as "advancing" (separate streams).
#[test]
fn prefetch_movement_does_not_unlock_a_repeated_realtime_block() {
    let owner = insert_owner();
    assert!(
        owner
            .note_stream_position(ProcessStream::Realtime, 48_000, 512)
            .0
    );
    assert!(
        owner
            .note_stream_position(ProcessStream::Prefetch, 480_000, 32_768)
            .0
    );
    let (flow, had) = owner.note_stream_position(ProcessStream::Realtime, 48_000, 512);
    assert!(had);
    assert!(
        !flow,
        "同一个实时块在 prefetch 移动之后仍然是“重复”，不得被解锁"
    );
    assert!(!owner.capture_transport_running());
}

/// Silence inside the start window must not be cleared by the gate (`repeated_nonzero` still stops
/// FL from sounding when stopped).
#[test]
fn the_start_window_keeps_the_output_open_across_pinned_silence() {
    let owner = insert_owner();
    let evidence = BlockEvidence {
        stream: ProcessStream::Realtime,
        position: 0,
        frames: 512,
        playing: false,
        recording: false,
        playing_rising: false,
        recording_rising: false,
        phase: TransportPhase::Resting,
        had_previous: true,
        allow_output: false,
        start_window: true,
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
        owner.capture_should_emit(Some(evidence), false),
        "窗口内静音必须放行，否则内容出现时是零→内容的阶跃"
    );
    let repeated = BlockEvidence {
        repeated_nonzero: true,
        ..evidence
    };
    assert!(
        !owner.capture_should_emit(Some(repeated), false),
        "FL 停播的重复非零内容仍然必须被门控"
    );
}

/// The first block after a gate clear must fade in, not output as-is.
#[test]
fn a_gate_clear_arms_a_fade_in_on_resume() {
    let owner = insert_owner();
    let frames = 64_usize;
    let mut first = vec![0.5_f32; frames];
    let mut second = vec![0.5_f32; frames];
    let mut planes = [first.as_mut_ptr(), second.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // First establish the "tail of the previous output".
    unsafe {
        owner.apply_output_declick(
            ProcessStream::Realtime,
            &mut crate::audio_abi::output_bus(&mut bus),
            frames,
        )
    };
    // Gate clear: write the tail to 0 and arm the next fade-in.
    unsafe {
        owner.apply_gate_fade_out(
            ProcessStream::Realtime,
            &mut crate::audio_abi::output_bus(&mut bus),
            frames,
        )
    };
    assert_eq!(first[frames - 1], 0.0);
    // Recovery: the block content is 0.5 and the first 64 frames must rise monotonically to 0.5.
    for sample in first.iter_mut().chain(second.iter_mut()) {
        *sample = 0.5;
    }
    unsafe {
        owner.apply_output_declick(
            ProcessStream::Realtime,
            &mut crate::audio_abi::output_bus(&mut bus),
            frames,
        )
    };
    assert!(
        first.windows(2).all(|pair| pair[0] <= pair[1]),
        "恢复后的前 64 帧必须单调淡入"
    );
    assert!(
        first[0] < 0.1 && (first[frames - 1] - 0.5).abs() < 1e-6,
        "第一帧接近 0、最后一帧到完整幅度（实测 {:?}）",
        (first[0], first[frames - 1])
    );
}

/// The output of prefetch/offline is never gated by transport state.
#[test]
fn prefetch_and_offline_never_look_stopped() {
    let owner = insert_owner();
    for stream in [ProcessStream::Prefetch, ProcessStream::Offline] {
        let evidence = BlockEvidence {
            stream,
            position: 0,
            frames: 512,
            playing: false,
            recording: false,
            playing_rising: false,
            recording_rising: false,
            phase: TransportPhase::Rolling,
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
            owner.capture_should_emit(Some(evidence), false),
            "{stream:?} 的输出稍后才被播放，不能因为此刻 kPlaying=0 被清空"
        );
    }
    let realtime = BlockEvidence {
        stream: ProcessStream::Realtime,
        position: 0,
        frames: 512,
        playing: false,
        recording: false,
        playing_rising: false,
        recording_rising: false,
        phase: TransportPhase::Rolling,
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
    assert!(!owner.capture_should_emit(Some(realtime), false));
    assert!(owner.capture_should_emit(
        Some(BlockEvidence {
            allow_output: true,
            ..realtime
        }),
        false
    ));
}

/// Panel readings take OR across streams: a prefetch 0 must not clear the realtime stream's 1.
#[test]
fn prefetch_playing_zero_does_not_clear_realtime_playing() {
    let owner = insert_owner();
    let samples: &'static [f32] = Box::leak(vec![0.25_f32; 8].into_boxed_slice());
    let realtime = InputBlock {
        start: 0,
        frames: 8,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    };
    owner
        .capture()
        .observe_with_stream(&realtime, ProcessStream::Realtime);
    let prefetch = InputBlock {
        playing: false,
        ..realtime
    };
    owner
        .capture()
        .observe_with_stream(&prefetch, ProcessStream::Prefetch);
    assert!(
        owner.capture().host_playing(),
        "prefetch 的 kPlaying=0 不得覆盖实时流的 kPlaying=1"
    );
    assert!(!owner.capture().capture_stream_playing(), "尚未选举捕获流");
}

/// Pinned position: after the first block it enters Resting; block-length jitter must not undo it.
#[test]
fn a_pinned_stream_enters_resting_after_the_first_block() {
    let owner = insert_owner();
    assert!(
        owner
            .note_stream_position(ProcessStream::Realtime, 0, 512)
            .0,
        "首块允许一次"
    );
    assert!(
        !owner
            .note_stream_position(ProcessStream::Realtime, 0, 512)
            .0,
        "同一块首的第二次出现是 Resting"
    );
    assert!(
        !owner
            .note_stream_position(ProcessStream::Realtime, 0, 480)
            .0,
        "停播时块长抖动不是位置推进"
    );
}

/// A noticeably larger block after a stopped block: one expansion is allowed, then back to Resting.
#[test]
fn a_pinned_start_that_grows_once_is_allowed_then_rests() {
    let owner = insert_owner();
    owner.note_stream_position(ProcessStream::Realtime, 0, 512);
    assert!(
        !owner
            .note_stream_position(ProcessStream::Realtime, 0, 512)
            .0
    );
    assert!(
        owner
            .note_stream_position(ProcessStream::Realtime, 0, 32_768)
            .0,
        "显著更大的块是起播候选，允许一次"
    );
    assert!(
        !owner
            .note_stream_position(ProcessStream::Realtime, 0, 32_768)
            .0,
        "扩展只允许一次，重复块必须 Resting"
    );
}

/// Real playback: every block head advances and it never enters Resting.
#[test]
fn a_real_playback_never_rests() {
    let owner = insert_owner();
    for index in 0..8_i64 {
        assert!(
            owner
                .note_stream_position(ProcessStream::Realtime, index * 512, 512)
                .0,
            "连续前进的第 {index} 块不能 Resting"
        );
    }
}
