use super::*;

/// Project position pinned while continuous advances: the effective position follows by increments.
#[test]
fn a_pinned_project_position_follows_continuous_time() {
    use crate::audio_abi::ProcessContext;
    let owner = insert_owner();
    let mut context = ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_CONTINUOUS_VALID,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        continuous_time_samples: 0,
        ..Default::default()
    };
    let first = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(first.position, 0);
    context.continuous_time_samples = 512;
    let second = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(second.position, 512);
    assert_eq!(
        PositionSource::from_code(
            owner.streams[ProcessStream::Realtime.index()]
                .last_source
                .load(Ordering::Acquire)
        ),
        Some(PositionSource::Continuous)
    );
    context.continuous_time_samples = 1_024;
    let third = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(third.position, 1_024);
    assert_eq!(third.phase, TransportPhase::Rolling);
}

/// When the host reports a new position the counter yields at once (R3): the anchor moves there and
/// the counter resets; the difference is only recorded in `jumps`.
#[test]
fn a_host_position_report_re_anchors_the_counter() {
    use crate::audio_abi::ProcessContext;
    let owner = insert_owner();
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    let mut context = ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_PLAYING,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        ..Default::default()
    };
    // Start window: the position is pinned and we count by block length; the content fingerprint
    // must be fed (`note_activity`, the counter's criterion `flowing()`).
    owner.streams[ProcessStream::Realtime.index()].note_activity(0xA001);
    let first = owner.note_stream_block(ProcessStream::Realtime, &context, 512, true, false);
    assert_eq!(first.position, 0);
    owner.streams[ProcessStream::Realtime.index()].note_activity(0xA002);
    let second = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(second.position, 512, "钉住期间按块长前进");
    owner.streams[ProcessStream::Realtime.index()].note_activity(0xA003);
    let third = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(third.position, 1_024);
    // The host resumes reporting: it says the real position is 1 500 while we counted 1 024.
    context.project_time_samples = 1_500;
    let fourth = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(
        fourth.position, 1_500,
        "宿主报的位置永远赢 —— 不做任何'纠正'"
    );
    assert_eq!(
        geometry.jumps.load(Ordering::Acquire),
        1,
        "差值必须被记成一次 jump（交给捕获侧纠正）"
    );
    assert_eq!(
        geometry.last_jump.load(Ordering::Acquire),
        1_500 - 1_536,
        "jump 是带符号的：正 = 计数器落后于宿主（计数器已经数到 1 536）"
    );
    assert!(
        fourth.resync,
        "宿主纠正了我们数出来的位置 ⇒ 交给捕获侧桥接/裁剪"
    );
    // Afterwards it advances by block length from the host anchor (content is changing).
    owner.streams[ProcessStream::Realtime.index()].note_activity(0xB001);
    owner.streams[ProcessStream::Realtime.index()].note_activity(0xB002);
    let fifth = owner.note_stream_block(ProcessStream::Realtime, &context, 512, false, false);
    assert_eq!(fifth.position, 2_012, "新锚点 + 一块长");
}

/// A user going back to the start (a 0.7 s loop) must start a new pass, not count as "reading lag".
#[test]
fn a_short_rewind_is_a_new_pass_not_a_drift() {
    use crate::audio_abi::ProcessContext;
    let owner = insert_owner();
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    let context = |position: i64| ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_PLAYING,
        sample_rate: 48_000.0,
        project_time_samples: position,
        ..Default::default()
    };
    // First pass: start at 10 000, play 0.7 s (33 blocks at 1024); the host reports every block.
    let mut last = 0;
    for index in 0..33_i64 {
        let block = owner.note_stream_block(
            ProcessStream::Realtime,
            &context(10_000 + index * 1_024),
            1_024,
            index == 0,
            false,
        );
        last = block.position;
    }
    assert_eq!(last, 10_000 + 32 * 1_024);
    assert_eq!(
        geometry.clock_rewinds.load(Ordering::Acquire),
        0,
        "第一遍全程前进：不得有任何回退"
    );
    // The user returns to the start and plays again: the host position goes back to 10 000.
    let replay = owner.note_stream_block(
        ProcessStream::Realtime,
        &context(10_000),
        1_024,
        false,
        false,
    );
    assert_eq!(
        replay.position, 10_000,
        "回退必须从宿主报的位置重新开始，不能被当成'宿主读数滞后'而接着上一遍的末尾"
    );
    assert!(replay.new_pass, "回退 = 新 pass");
    assert_eq!(
        geometry.jumps.load(Ordering::Acquire),
        0,
        "pass 边界不是 jump：它是用户动作，不需要记账纠正"
    );
    // Third pass: play again, the position still counts from 10 000 (not the previous pass end).
    let third = owner.note_stream_block(
        ProcessStream::Realtime,
        &context(10_000),
        1_024,
        false,
        false,
    );
    assert_eq!(third.position, 10_000, "同一位置重复起播仍然落在同一处");
}

/// Short loop: an equal block head with advancing continuous means cycle_wrap, forcing Rolling.
#[test]
fn a_short_cycle_wrap_is_not_resting() {
    use crate::audio_abi::ProcessContext;
    let owner = insert_owner();
    let mut context = ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_CYCLE_ACTIVE
            | crate::audio_abi::PROCESS_CONTEXT_CYCLE_VALID
            | crate::audio_abi::PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID
            | crate::audio_abi::PROCESS_CONTEXT_TEMPO_VALID
            | crate::audio_abi::PROCESS_CONTEXT_CONTINUOUS_VALID,
        sample_rate: 1_000.0,
        project_time_samples: 0,
        continuous_time_samples: 0,
        project_time_music: 0.0,
        cycle_start_music: 0.0,
        cycle_end_music: 1.0,
        tempo: 60.0,
        ..Default::default()
    };
    let first = owner.note_stream_block(ProcessStream::Realtime, &context, 1_000, false, false);
    assert_eq!(first.phase, TransportPhase::Start);
    context.continuous_time_samples = 1_000;
    let second = owner.note_stream_block(ProcessStream::Realtime, &context, 1_000, false, false);
    assert!(second.cycle_wrap, "continuous 前进而块首相同就是回卷");
    assert_eq!(second.phase, TransportPhase::Rolling);
}

/// The loop region's `[start, end)` in project samples must match music time.
#[test]
fn cycle_region_returns_the_loop_region_in_project_samples() {
    let owner = insert_owner();
    let context = crate::block_context::BlockContext {
        sample_rate: 48_000.0,
        project_time_samples: 96_000,
        cycle_active: true,
        cycle_valid: true,
        tempo: Some(120.0),
        music: Some(4.0),
        cycle_start_music: 0.0,
        cycle_end_music: 8.0,
        ..Default::default()
    };
    // 120 BPM: 4 beats = 2 s = 96 000 frames; an 8-beat loop = 4 s = 192 000 frames.
    assert_eq!(
        owner.cycle_region(context, 48_000.0, 96_000),
        Some((0, 192_000))
    );
}

/// A block crossing the loop end is cut into two segments, the second returning to the cycle start.
#[test]
fn a_block_crossing_the_cycle_end_is_split() {
    use crate::audio_abi::ProcessContext;
    let owner = insert_owner();
    let context = ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_CYCLE_ACTIVE
            | crate::audio_abi::PROCESS_CONTEXT_CYCLE_VALID
            | crate::audio_abi::PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID
            | crate::audio_abi::PROCESS_CONTEXT_TEMPO_VALID,
        sample_rate: 1_000.0,
        project_time_samples: 3_900,
        project_time_music: 3.9,
        cycle_start_music: 0.0,
        cycle_end_music: 4.0,
        tempo: 60.0,
        ..Default::default()
    };
    let split = owner.block_split(&context, 200, 1_000.0, 3_900);
    assert_eq!(split.count, 2);
    assert_eq!(split.parts[0].position, 3_900);
    assert_eq!(split.parts[0].frames, 100);
    assert_eq!(split.parts[1].position, 0);
    assert_eq!(split.parts[1].input_offset, 100);
    assert_eq!(split.parts[1].frames, 100);
}
