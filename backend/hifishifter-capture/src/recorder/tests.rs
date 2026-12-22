use super::*;

/// Builds a spare buffer of `frames` frames.
fn spare(capacity: usize, channels: u8) -> Segment {
    Segment {
        origin: 0,
        sample_rate: 0,
        planes: vec![vec![0.0; capacity]; channels as usize],
        filled: 0,
        loss: SegmentLoss::First,
        loop_start: None,
        loop_end: None,
        pass_id: 0,
        source_key: None,
        peak: [0.0; 2],
        closed: ClosedReason::Full,
        coverage: std::array::from_fn(|_| 0..0),
        coverage_len: 0,
        coverage_overrun: false,
        _reservation: None,
    }
}

/// Builds a one-channel block whose sample values equal the frame number.
fn block(start: i64, frames: usize, rate: f64) -> (Vec<f32>, InputBlock<'static>) {
    // Leak a sample buffer so the `InputBlock` borrow is 'static (test only).
    let samples: &'static [f32] = Box::leak(
        (0..frames)
            .map(|index| index as f32 / 1024.0)
            .collect::<Vec<f32>>()
            .into_boxed_slice(),
    );
    (
        samples.to_vec(),
        InputBlock {
            start,
            frames,
            sample_rate: rate,
            planes: [Some(samples), None],
            playing: true,
        },
    )
}

/// The same block, but the host is **not playing** (still processed after stopping).
fn paused(view: InputBlock<'_>) -> InputBlock<'_> {
    InputBlock {
        playing: false,
        ..view
    }
}

fn started(capacity: usize, spares: usize) -> Capture {
    let mut capture = Capture::default();
    capture.start(
        1,
        capacity,
        (0..spares).map(|_| spare(capacity, 1)).collect(),
        [Some(spare(capacity, 1)), None],
        0,
        1,
    );
    capture
}

fn ctx(stream: ProcessStream, playing: bool, recording: bool, flow: bool) -> BlockContext {
    BlockContext {
        stream,
        capture_epoch: 0,
        position_source: PositionSource::Project,
        playing,
        recording,
        phase: if flow {
            TransportPhase::Rolling
        } else {
            TransportPhase::Start
        },
        playing_rising: false,
        recording_rising: false,
        cycle_wrap: false,
        cycle_start: None,
        cycle_end: None,
        new_pass: false,
        transport_active: flow || playing,
        start_window: flow,
        epoch: 0,
        new_epoch: false,
        rebase_frames: 0,
        part: 0,
        advancing: flow,
        resync: false,
        resync_limit_frames: 0,
        preceding_silent_frames: 0,
        counted: false,
        discard_pre_roll: false,
        raw_start: 0,
        position_trusted: true,
        publish_deferred: false,
        prune_before: 0,
        pass_sequence: 0,
        transport_generation: 0,
        preview: false,
    }
}

fn ctx_phase(
    stream: ProcessStream,
    playing: bool,
    phase: TransportPhase,
    playing_rising: bool,
) -> BlockContext {
    BlockContext {
        phase,
        playing_rising,
        ..ctx(stream, playing, false, false)
    }
}

/// A time-base switch must shift the **whole take**, not only the active segment.
#[test]
fn rebase_take_moves_already_sealed_segments_too() {
    let mut capture = started(8, 2);
    for start in [31_000, 31_004] {
        let (_, view) = block(start, 4, 48_000.0);
        capture.on_block(view);
    }
    // 8-frame capacity: the first segment is sealed; the next block enters the second.
    let (_, view) = block(31_008, 4, 48_000.0);
    capture.on_block(view);
    assert!(!capture.sealed.is_empty());
    assert!(capture.rebase_take(-31_000));
    for segment in capture.sealed.iter().chain(capture.active.iter()) {
        assert!(segment.origin >= 0, "rebase 后不得有负起点");
        assert!(segment.span().start < 16, "整条 take 应回到事件本地域");
    }
    assert!(capture.rebased_frames >= 31_000);
}

/// A domain switch must also shift the lookbehind pending and clear its de-dup key.
#[test]
fn rebase_take_moves_pending_segments_and_clears_their_keys() {
    let mut capture = started(64, 2);
    capture.sample_rate = 48_000;
    let mut active = spare(64, 2);
    active.origin = 906_000;
    active.filled = 16;
    capture.active = Some(active);
    let mut pending = spare(64, 2);
    pending.origin = 938_768;
    pending.filled = 8;
    capture.pendings[0].buffer = Some(pending);
    capture.pendings[0].ready = true;
    capture.pendings[0].stream = Some(ProcessStream::Realtime);
    capture.pendings[0].key = Some((938_768, 8, 48_000));
    assert!(capture.rebase_take(-906_000));
    assert_eq!(
        capture.active.as_ref().map(|segment| segment.origin),
        Some(0)
    );
    assert_eq!(
        capture.pendings[0]
            .buffer
            .as_ref()
            .map(|segment| segment.origin),
        Some(32_768)
    );
    assert!(capture.pendings[0].key.is_none(), "旧去重键必须失效");
    assert_eq!(capture.expected_next, Some(16));
}

/// A new transport epoch must void the previous pass's pending.
#[test]
fn begin_transport_pass_discards_pending_from_the_previous_epoch() {
    let mut capture = started(64, 2);
    capture.pendings[0].buffer = Some(spare(64, 2));
    capture.pendings[0].ready = true;
    capture.pendings[0].stream = Some(ProcessStream::Realtime);
    capture.pendings[0].key = Some((0, 8, 48_000));
    capture.begin_transport_pass(2);
    assert!(!capture.pendings[0].ready);
    assert!(capture.pendings[0].key.is_none());
    assert!(capture.pendings[0].stream.is_none());
}

/// A stopped block must neither advance position nor write material, even if its content changes
/// or is silent.
#[test]
fn a_stopped_transport_never_writes_even_with_live_input() {
    let mut capture = started(64, 2);
    let (_, view) = block(0, 4, 48_000.0);
    capture.on_block(view);
    let mut stopped = ctx(ProcessStream::Realtime, false, false, false);
    stopped.phase = TransportPhase::Rolling;
    for start in [4, 8, 12] {
        let (_, view) = block(start, 4, 48_000.0);
        assert_eq!(
            capture.on_block_with_context(paused(view), stopped),
            CaptureOutcome::NotPlaying
        );
    }
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1);
    assert_eq!(sealed[0].span(), 0..4);
}

#[test]
fn unknown_process_modes_are_rejected_instead_of_becoming_realtime() {
    assert_eq!(ProcessStream::from_mode(0), Some(ProcessStream::Realtime));
    assert_eq!(ProcessStream::from_mode(1), Some(ProcessStream::Prefetch));
    assert_eq!(ProcessStream::from_mode(2), Some(ProcessStream::Offline));
    assert_eq!(ProcessStream::from_mode(3), None);
    assert_eq!(ProcessStream::from_mode(-1), None);
}

/// Contiguous blocks must go into the **same** segment at the correct in-segment offsets.
#[test]
fn contiguous_blocks_accumulate_into_one_segment() {
    let mut capture = started(16, 2);
    for start in [0, 4, 8] {
        let (_, view) = block(start, 4, 48_000.0);
        assert_eq!(capture.on_block(view), CaptureOutcome::Captured);
    }
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1);
    let segment = &sealed[0];
    assert_eq!(segment.span(), 0..12);
    assert_eq!(segment.filled, 12);
    assert_eq!(segment.planes[0].len(), 12, "封口必须截到实际写入长度");
    // Block 0's sample value is frame/1024, so offset i holds i/1024.
    assert!((segment.planes[0][5] - 1.0 / 1024.0).abs() < 1e-9);
    assert_eq!(segment.loss, SegmentLoss::First);
}

/// A jump must split the segment: one segment cannot hold two non-adjacent project times
/// (core invariant: a segment is "physically contiguous", else `origin + offset` no longer
/// matches the real position).
#[test]
fn a_position_jump_starts_a_new_segment_and_records_the_gap() {
    let mut capture = started(16, 2);
    let (_, first) = block(0, 4, 48_000.0);
    assert_eq!(capture.on_block(first), CaptureOutcome::Captured);
    // Jump to project position 100: the 96 frames in between were not recorded.
    let (_, second) = block(100, 4, 48_000.0);
    assert_eq!(capture.on_block(second), CaptureOutcome::Captured);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2);
    assert_eq!(sealed[0].span(), 0..4);
    assert_eq!(sealed[0].closed, ClosedReason::Jump);
    assert_eq!(sealed[1].span(), 100..104);
    assert_eq!(sealed[1].loss, SegmentLoss::Gap { skipped_frames: 96 });
    assert_eq!(capture.gaps, 1);
}

/// A full segment seals itself and the next block lands in a new segment (a spare is consumed).
#[test]
fn a_full_segment_is_sealed_and_replaced_from_the_spare_pool() {
    let mut capture = started(8, 2);
    for start in [0, 4, 8, 12] {
        let (_, view) = block(start, 4, 48_000.0);
        capture.on_block(view);
    }
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2, "8 帧一段，共 16 帧 ⇒ 2 段");
    assert_eq!(sealed[0].span(), 0..8);
    assert_eq!(sealed[1].span(), 8..16);
    assert_eq!(sealed[0].closed, ClosedReason::Full);
}

/// When spares run out, capture **stops** instead of blocking or allocating.
#[test]
fn running_out_of_spares_stops_capture_instead_of_blocking() {
    let mut capture = started(8, 1);
    // The first segment used the only spare; the second has nowhere to go.
    for start in [0, 4, 8, 12] {
        let (_, view) = block(start, 4, 48_000.0);
        capture.on_block(view);
    }
    assert!(capture.is_stopped());
    assert_eq!(capture.stopped_reason(), Some(ClosedReason::NoSpare));
}

/// A backward position (loop rewind) **starts a new segment**; overlap is resolved by the
/// timeline view ("later wins"). Not dropped: loop recording is the main use, and dropping the
/// second lap would throw away what the user just sang.
#[test]
fn a_backward_jump_starts_a_new_segment_so_the_last_pass_can_win() {
    let mut capture = started(64, 2);
    let (_, first) = block(100, 4, 48_000.0);
    capture.on_block(first);
    let (_, backward) = block(0, 4, 48_000.0);
    capture.on_block(backward);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2, "倒退的块必须另起一段");
    assert_eq!(sealed[0].span(), 100..104);
    assert_eq!(sealed[1].span(), 0..4);
    assert_eq!(sealed[1].loss, SegmentLoss::Backward);
    assert_eq!(capture.backwards, 1);
}

/// A sample-rate change must stop capture: recorded "seconds" and the new block are no longer
/// comparable.
#[test]
fn a_sample_rate_change_stops_the_capture() {
    let mut capture = started(64, 2);
    let (_, first) = block(0, 4, 48_000.0);
    capture.on_block(first);
    let (_, changed) = block(4, 4, 44_100.0);
    assert_eq!(capture.on_block(changed), CaptureOutcome::RateChanged);
    assert_eq!(capture.stopped_reason(), Some(ClosedReason::RateChanged));
}

/// With no usable input write **equal-length zeros** to keep the timeline continuous (skipping
/// would leave stale content, or make segment length disagree with project time).
#[test]
fn a_block_without_input_writes_silence_of_the_same_length() {
    let mut capture = started(64, 2);
    let (_, view) = block(0, 4, 48_000.0);
    capture.on_block(view);
    let silent = InputBlock {
        start: 4,
        frames: 4,
        sample_rate: 48_000.0,
        planes: [None, None],
        playing: true,
    };
    assert_eq!(capture.on_block(silent), CaptureOutcome::SilentInput);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed[0].span(), 0..8);
    assert_eq!(&sealed[0].planes[0][4..8], &[0.0, 0.0, 0.0, 0.0]);
    assert_eq!(capture.silent_blocks, 1);
}

/// Blocks with an invalid position / sample rate are dropped and do not pollute the timeline.
#[test]
fn a_block_without_a_usable_position_is_dropped() {
    let mut capture = started(64, 2);
    let bad = InputBlock {
        start: 0,
        frames: 4,
        sample_rate: f64::NAN,
        planes: [None, None],
        playing: true,
    };
    assert_eq!(capture.on_block(bad), CaptureOutcome::NoPosition);
    assert_eq!(capture.dropouts, 1);
    assert!(capture.finish(ClosedReason::Stopped).is_empty());
}

/// Peaks are tracked per channel.
#[test]
fn peak_is_tracked_per_channel() {
    let left: &'static [f32] = Box::leak(vec![-0.5, 0.25].into_boxed_slice());
    let right: &'static [f32] = Box::leak(vec![0.75, -0.1].into_boxed_slice());
    let mut capture = Capture::default();
    capture.start(2, 64, vec![spare(64, 2)], [None, None], 0, 1);
    let view = InputBlock {
        start: 0,
        frames: 2,
        sample_rate: 44_100.0,
        planes: [Some(left), Some(right)],
        playing: true,
    };
    capture.on_block(view);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert!((sealed[0].peak[0] - 0.5).abs() < 1e-6);
    assert!((sealed[0].peak[1] - 0.75).abs() < 1e-6);
}

/// Segments written without input are **all zeros** with no non-finite values. The projection
/// decides silence from exactly these samples (`timeline::Tape::is_silent`); stale values here
/// would turn a fully silent recording into noise on the timeline.
#[test]
fn a_segment_without_input_is_all_zero() {
    let mut capture = started(64, 2);
    let silent = InputBlock {
        start: 0,
        frames: 8,
        sample_rate: 48_000.0,
        planes: [None, None],
        playing: true,
    };
    capture.on_block(silent);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert!(sealed[0]
        .planes
        .iter()
        .all(|plane| plane.iter().all(|sample| *sample == 0.0)));
    assert!(!sealed[0].has_nonfinite());
}

/// **Standby writes not one sample**: recording pressed while the host is stopped yields no
/// material. This protects the semantics "material position is decided by playback, not by the
/// key press"; otherwise the same action would give two results depending on key timing.
#[test]
fn standby_writes_nothing_until_the_host_plays() {
    let mut capture = started(64, 2);
    // Host not playing: repeated blocks must still produce no material.
    for start in [0, 4, 8, 12] {
        let (_, view) = block(start, 4, 48_000.0);
        assert_eq!(
            capture.on_block(paused(view)),
            CaptureOutcome::NotPlaying,
            "宿主没在播放时不该写任何块"
        );
    }
    assert!(!capture.is_started(), "没播过就还是待命");
    assert_eq!(capture.captured_frames(), 0);
    assert!(capture.finish(ClosedReason::Stopped).is_empty());
}

/// **The first frame of material is the frame where the host starts playing**, not where it
/// stood when record was pressed (the fix for "record first, then play records nothing": the
/// host starts at 20 s, the material must start at 20 s even if record was pressed at 0 s).
#[test]
fn the_first_frame_follows_the_host_not_the_button() {
    let mut capture = started(64, 2);
    // When the user pressed record the host stood at 0 and kept processing there.
    for start in [0, 0, 0] {
        let (_, view) = block(start, 4, 48_000.0);
        assert_eq!(capture.on_block(paused(view)), CaptureOutcome::NotPlaying);
    }
    assert!(!capture.is_started(), "宿主没播放就还是待命");
    // The user pressed play; the host starts at frame 20.
    let (_, first) = block(20, 4, 48_000.0);
    assert_eq!(capture.on_block(first), CaptureOutcome::Captured);
    assert!(capture.is_started());
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(
        sealed[0].span(),
        20..24,
        "素材起点必须是宿主起播的位置，而不是按下录制时宿主停的位置"
    );
}

/// **Stopping does not seal**: pause only stops growth, and a restart with a contiguous
/// position continues seamlessly (the user listens, then keeps recording; promoting on stop
/// would make "continue" impossible).
#[test]
fn a_paused_transport_keeps_the_take_and_resumes_seamlessly() {
    let mut capture = started(64, 2);
    let (_, first) = block(0, 4, 48_000.0);
    capture.on_block(first);
    // Stopped: the host pins the position at 4 and keeps processing (REAPER behaviour).
    for _ in 0..5 {
        let (_, stalled) = block(4, 4, 48_000.0);
        assert_eq!(
            capture.on_block(paused(stalled)),
            CaptureOutcome::NotPlaying
        );
    }
    assert!(!capture.is_stopped(), "停播不该结束这次捕获");
    // Playback restarts with the position joining exactly.
    let (_, resumed) = block(4, 4, 48_000.0);
    assert_eq!(capture.on_block(resumed), CaptureOutcome::Captured);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "续录必须落在同一个段里");
    assert_eq!(sealed[0].span(), 0..8);
    assert_eq!(capture.backwards, 0, "暂停不该被记成一次位置倒退");
    assert_eq!(capture.gaps, 0, "暂停不该被记成一次跳跃");
}

/// Continuing from **elsewhere** after stopping: a non-contiguous position splits as a jump and
/// is not taken as continuous.
#[test]
fn resuming_somewhere_else_is_a_jump_not_a_continuation() {
    let mut capture = started(64, 2);
    let (_, first) = block(0, 4, 48_000.0);
    capture.on_block(first);
    let (_, stalled) = block(4, 4, 48_000.0);
    capture.on_block(paused(stalled));
    let (_, elsewhere) = block(100, 4, 48_000.0);
    assert_eq!(capture.on_block(elsewhere), CaptureOutcome::Captured);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2);
    assert_eq!(sealed[1].loss, SegmentLoss::Gap { skipped_frames: 96 });
}

/// **Reaching the limit really stops**, with an attributable reason (a limit that only logs and
/// keeps recording is worse than none).
#[test]
fn the_duration_limit_stops_the_capture() {
    let mut capture = Capture::default();
    capture.start(1, 64, vec![spare(64, 1)], [None, None], 8, 1);
    let (_, first) = block(0, 4, 48_000.0);
    assert_eq!(capture.on_block(first), CaptureOutcome::Captured);
    let (_, second) = block(4, 4, 48_000.0);
    assert_eq!(capture.on_block(second), CaptureOutcome::LimitReached);
    assert!(capture.is_stopped());
    assert_eq!(capture.stopped_reason(), Some(ClosedReason::LimitReached));
    // The limit is an **end** reason: the user must know.
    assert!(ClosedReason::LimitReached.is_notable());
}

/// The limit warning fires 10 s before reaching it. Uses a real sample rate because capture
/// accepts only `8000..=384000` (`normalize_rate`); a toy rate would make every block "no
/// usable position".
#[test]
fn the_limit_warning_fires_ten_seconds_early() {
    let rate = 48_000.0;
    // Limit 20 s = 960000 frames; segment capacity is large enough for 11 s in one segment.
    let mut capture = Capture::default();
    capture.start(
        1,
        600_000,
        vec![spare(600_000, 1)],
        [None, None],
        960_000,
        1,
    );
    // One block per second.
    for second in 0..11_i64 {
        let (_, view) = block(second * 48_000, 48_000, rate);
        capture.on_block(view);
        if second == 0 {
            assert!(
                !capture.limit_warning(),
                "还剩 19 秒时不该预警（预警线是 10 秒）"
            );
        }
    }
    // 11 s recorded, 9 s left, below 10 s.
    assert!(capture.limit_warning(), "还剩 9 秒时必须预警");
    assert!(!capture.is_stopped(), "预警不是停止：还没到上限");
}

/// With no limit (`max_frames == 0`) it never warns and never stops by itself.
#[test]
fn an_unlimited_capture_never_warns() {
    let mut capture = started(64, 2);
    for start in [0, 4, 8, 12] {
        let (_, view) = block(start, 4, 48_000.0);
        capture.on_block(view);
    }
    assert!(!capture.limit_warning());
    assert!(!capture.is_stopped());
}
/// Host pre-roll (negative `projectTimeSamples`) is clamped before writing. A negative start
/// would project to a negative clip and the render side would shift the content by the
/// pre-roll; clamping with the source offset skipping the same frames is the correct alignment.
#[test]
fn a_negative_preroll_block_is_clamped_into_the_project_domain() {
    let mut capture = started(64, 2);
    let (_, view) = block(-8, 16, 48_000.0);
    assert_eq!(capture.on_block(view), CaptureOutcome::Captured);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1);
    assert_eq!(sealed[0].span(), 0..8, "只能写工程 0 之后的部分");
    assert!(
        (sealed[0].planes[0][0] - 8.0 / 1024.0).abs() < 1e-9,
        "源偏移必须跳过与 pre-roll 等长的帧数，否则内容整体前移"
    );
    assert_eq!(capture.preroll_frames_dropped, 8);
}

/// A block entirely before project 0 is not written and does not advance to "recording".
#[test]
fn a_fully_negative_block_does_not_start_the_capture() {
    let mut capture = started(64, 2);
    let (_, view) = block(-16, 16, 48_000.0);
    assert_eq!(capture.on_block(view), CaptureOutcome::NotPlaying);
    assert!(!capture.is_started());
    assert_eq!(capture.captured_frames(), 0);
    assert!(capture.finish(ClosedReason::Stopped).is_empty());
    assert_eq!(capture.preroll_frames_dropped, 16);
}

/// `kPlaying` lags but position advances contiguously: lookbehind recovers the first block
/// (regression of a user report: with ASIO Guard / anticipative FX the first blocks may have
/// `playing == false`).
#[test]
fn a_lagging_playing_bit_still_captures_the_first_block() {
    let mut capture = started(64, 2);
    let (_, first) = block(100, 8, 48_000.0);
    assert_eq!(
        capture.on_block_with_flow(paused(first), true),
        CaptureOutcome::NotPlaying,
        "第一块只暂存，等下一块证明连续性"
    );
    assert!(!capture.is_started());
    assert_eq!(capture.span(), None, "pending 不是素材");
    let (_, second) = block(108, 8, 48_000.0);
    assert_eq!(
        capture.on_block_with_flow(paused(second), true),
        CaptureOutcome::Captured,
        "第二块连续 ⇒ 提交 pending 并继续写"
    );
    assert!(capture.is_started());
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1);
    assert_eq!(sealed[0].span(), 100..116);
    assert_eq!(sealed[0].filled, 16, "开头那一块不能丢");
    assert_eq!(capture.pending_committed, 1);
}

/// `kPlaying` rises on the second block: the first block is likewise recovered from pending.
#[test]
fn a_playing_edge_on_the_second_block_commits_the_pending_first_one() {
    let mut capture = started(64, 2);
    let (_, first) = block(20, 8, 48_000.0);
    assert_eq!(
        capture.on_block_with_flow(paused(first), true),
        CaptureOutcome::NotPlaying
    );
    let (_, second) = block(28, 8, 48_000.0);
    assert_eq!(capture.on_block(second), CaptureOutcome::Captured);
    assert!(capture.is_started());
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed[0].span(), 20..36);
    assert_eq!(sealed[0].filled, 16);
}

/// A forward seek of one block while stopped, then pinned again, must not be recorded.
#[test]
fn a_seek_block_while_stopped_is_discarded_by_the_lookbehind() {
    let mut capture = started(64, 2);
    let (_, seek) = block(100, 8, 48_000.0);
    assert_eq!(
        capture.on_block_with_flow(paused(seek), true),
        CaptureOutcome::NotPlaying
    );
    // The next block changed position (not contiguous): pending is replaced and the old
    // candidate dropped.
    let (_, elsewhere) = block(200, 8, 48_000.0);
    assert_eq!(
        capture.on_block_with_flow(paused(elsewhere), true),
        CaptureOutcome::NotPlaying
    );
    assert!(!capture.is_started());
    assert_eq!(capture.captured_frames(), 0);
    assert!(capture.finish(ClosedReason::Stopped).is_empty());
    assert!(capture.pending_discarded >= 1);
}

/// Segments produced by a jump must be reported one by one, not merged: record 3 s, jump to
/// 30 s, record 3 s; the union 0..33 s would claim everything was recorded while 27 s are empty.
#[test]
fn merge_runs_keeps_a_jump_as_two_islands() {
    assert_eq!(
        merge_runs([0..4, 4..8, 3000..3004], MAX_CAPTURE_RUNS),
        vec![0..8, 3000..3004],
    );
}

/// Adjacent segments must merge: one 40 s recording is **one** range, not five.
#[test]
fn merge_runs_joins_touching_segments() {
    assert_eq!(
        merge_runs([0..4, 4..8, 8..12], MAX_CAPTURE_RUNS),
        vec![0..12]
    );
    // Overlaps merge too (a loop rewind makes a later segment cover an earlier tail).
    assert_eq!(merge_runs([0..10, 6..14], MAX_CAPTURE_RUNS), vec![0..14]);
}

/// Unordered input must be sorted first, else the "smallest gap" is chosen wrongly and the
/// output is no longer ascending.
#[test]
fn merge_runs_sorts_its_input() {
    assert_eq!(
        merge_runs([3000..3004, 0..4, 4..8], MAX_CAPTURE_RUNS),
        vec![0..8, 3000..3004],
    );
}

/// A zero-length range does not count as recorded (appears when position advances but no
/// samples were written).
#[test]
fn merge_runs_drops_empty_ranges() {
    assert_eq!(merge_runs([5..5, 0..4], MAX_CAPTURE_RUNS), vec![0..4]);
    assert!(merge_runs([], MAX_CAPTURE_RUNS).is_empty());
}

/// Above the cap the **smallest gaps** are merged: large holes stay, thin seams may go.
#[test]
fn merge_runs_collapses_the_smallest_gaps_first() {
    // Three 1-frame segments with gaps of 1 and 1000.
    let merged = merge_runs([0..1, 2..3, 1003..1004], 2);
    assert_eq!(merged, vec![0..3, 1003..1004], "应当先吃掉 1 帧那条缝");
    // With a cap of 1 a single range covering the whole span remains.
    assert_eq!(merge_runs([0..1, 2..3, 1003..1004], 1), vec![0..1004]);
}
fn capture_with_both_streams(capacity: usize, spares: usize) -> Capture {
    let mut capture = Capture::default();
    capture.start(
        1,
        capacity,
        (0..spares).map(|_| spare(capacity, 1)).collect(),
        [Some(spare(capacity, 1)), Some(spare(capacity, 1))],
        0,
        1,
    );
    capture
}

/// A host using only prefetch: capture must follow it and not wait for the realtime stream.
#[test]
fn a_prefetch_only_host_is_captured_with_its_own_lookbehind() {
    let mut capture = capture_with_both_streams(64, 2);
    let (_, first) = block(0, 4, 48_000.0);
    assert_eq!(
        capture.on_block_with_context(
            paused(first),
            ctx(ProcessStream::Prefetch, false, false, true)
        ),
        CaptureOutcome::NotPlaying,
        "首块先暂存"
    );
    let (_, second) = block(4, 4, 48_000.0);
    assert_eq!(
        capture.on_block_with_context(
            paused(second),
            ctx(ProcessStream::Prefetch, false, false, true)
        ),
        CaptureOutcome::Captured,
        "同一流连续两块 ⇒ 选举并提交首块"
    );
    assert_eq!(capture.elected_stream(), Some(ProcessStream::Prefetch));
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1);
    assert_eq!(sealed[0].span(), 0..8, "开头那一块不能丢");
}

/// Two interleaved streams: the old behaviour of a new segment on every block must be gone.
#[test]
fn interleaved_streams_do_not_fragment_the_capture() {
    let mut capture = capture_with_both_streams(64, 2);
    let feeds = [
        (ProcessStream::Prefetch, 0, 4),
        (ProcessStream::Realtime, 0, 4),
        (ProcessStream::Prefetch, 4, 4),
        (ProcessStream::Realtime, 4, 4),
    ];
    for (stream, start, frames) in feeds {
        let (_, view) = block(start, frames, 48_000.0);
        let _ = capture.on_block_with_context(paused(view), ctx(stream, false, false, true));
    }
    assert_eq!(capture.elected_stream(), Some(ProcessStream::Prefetch));
    assert_eq!(capture.backwards, 0, "另一条流不能把 expected_next 撕碎");
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1);
    assert_eq!(sealed[0].span(), 0..8);
    assert_eq!(capture.stream_switches, 0);
}

/// Half-overlap at a handover must trim the prefix and not start a new segment.
#[test]
fn a_partially_overlapping_block_continues_the_same_segment() {
    let mut capture = started(64, 2);
    let (_, first) = block(0, 4, 48_000.0);
    assert_eq!(capture.on_block(first), CaptureOutcome::Captured);
    let (_, overlap) = block(2, 4, 48_000.0);
    assert_eq!(capture.on_block(overlap), CaptureOutcome::Captured);
    assert_eq!(capture.overlapped_frames, 2);
    assert_eq!(capture.captured_frames(), 6);
    assert_eq!(capture.span(), Some(0..6));
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "半重叠不是跳跃，不得切段");
    assert_eq!(sealed[0].span(), 0..6);
}

/// A whole-block repeat of the same range is not new material.
#[test]
fn an_exact_repeat_of_the_same_interval_is_skipped() {
    let mut capture = started(64, 2);
    let (_, first) = block(0, 4, 48_000.0);
    assert_eq!(capture.on_block(first), CaptureOutcome::Captured);
    let (_, repeat) = block(0, 4, 48_000.0);
    assert_eq!(capture.on_block(repeat), CaptureOutcome::Repeated);
    assert_eq!(capture.repeated_blocks, 1);
    assert_eq!(capture.captured_frames(), 4);
    assert_eq!(capture.span(), Some(0..4));
}

/// When `kRecording` appears, hand over from prefetch to the realtime stream at once.
#[test]
fn a_recording_block_hands_over_to_the_realtime_stream_immediately() {
    let mut capture = capture_with_both_streams(64, 2);
    for start in [0, 4] {
        let (_, view) = block(start, 4, 48_000.0);
        let _ = capture.on_block_with_context(
            paused(view),
            ctx(ProcessStream::Prefetch, false, false, true),
        );
    }
    assert_eq!(capture.elected_stream(), Some(ProcessStream::Prefetch));
    let (_, live) = block(8, 4, 48_000.0);
    assert_eq!(
        capture.on_block_with_context(
            paused(live),
            ctx(ProcessStream::Realtime, false, true, true)
        ),
        CaptureOutcome::Captured,
        "录音流的第一块不能被一条安静的首块延迟掉"
    );
    assert_eq!(capture.elected_stream(), Some(ProcessStream::Realtime));
    assert_eq!(capture.stream_switches, 1);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(
        sealed.len(),
        1,
        "连续交接必须留在同一段里，不能因换流而切段"
    );
    assert_eq!(sealed[0].span(), 0..12);
}

/// A Resting block is not written even with `kPlaying`.
#[test]
fn a_resting_block_is_not_written_even_when_playing() {
    let mut capture = started(64, 2);
    let (_, first) = block(0, 4, 48_000.0);
    assert_eq!(capture.on_block(first), CaptureOutcome::Captured);
    let (_, repeat) = block(0, 4, 48_000.0);
    assert_eq!(
        capture.on_block_with_context(
            repeat,
            ctx_phase(
                ProcessStream::Realtime,
                true,
                TransportPhase::Resting,
                false
            )
        ),
        CaptureOutcome::NotPlaying
    );
    assert_eq!(capture.captured_frames(), 4);
    assert_eq!(capture.resting_blocks, 1);
}

/// A rising edge overwrites the same-geometry block written while stopped with new content,
/// instead of dropping it as a repeat.
#[test]
fn a_rising_edge_overwrites_the_stopped_same_geometry_block() {
    let mut capture = started(64, 2);
    let (_, first) = block(0, 4, 48_000.0);
    assert_eq!(capture.on_block(first), CaptureOutcome::Captured);
    let samples: &'static [f32] = Box::leak(vec![0.5_f32; 4].into_boxed_slice());
    let replacement = InputBlock {
        start: 0,
        frames: 4,
        sample_rate: 48_000.0,
        planes: [Some(samples), None],
        playing: true,
    };
    assert_eq!(
        capture.on_block_with_context(
            replacement,
            ctx_phase(ProcessStream::Realtime, true, TransportPhase::Resting, true)
        ),
        CaptureOutcome::Captured
    );
    assert_eq!(capture.captured_frames(), 4, "覆盖写不是新增帧");
    assert_eq!(capture.overwritten_blocks, 1);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed[0].planes[0], vec![0.5; 4]);
}

/// A rewind trims the tail of the previous segment that crosses the new start.
#[test]
fn a_backward_wrap_trims_the_overhang_tail() {
    let mut capture = started(64, 2);
    for start in [100, 104] {
        let (_, view) = block(start, 4, 48_000.0);
        assert_eq!(capture.on_block(view), CaptureOutcome::Captured);
    }
    // Restart at the same loop start: [104,108) of the previous segment [100,108) is the
    // overhanging tail.
    let (_, wrap) = block(100, 4, 48_000.0);
    assert_eq!(capture.on_block(wrap), CaptureOutcome::Captured);
    assert_eq!(capture.overhang_trimmed_frames, 4);
    assert_eq!(capture.captured_frames(), 8, "4 - 4 + 4 + 4");
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2);
    assert_eq!(sealed[0].span(), 100..104);
    assert_eq!(sealed[1].span(), 100..104);
}

/// A rewind block must not be swallowed by the "fully covered" test. While stopped the host
/// redelivers the same range (skip), but on a loop rewind the start returns to the same position
/// **while audio keeps flowing**; sharing one rule would drop the first block of every lap.
#[test]
fn a_wrap_block_with_live_audio_starts_a_new_pass() {
    let mut capture = started(16, 2);
    for start in [0, 4, 8] {
        let (_, view) = block(start, 4, 48_000.0);
        assert_eq!(capture.on_block(view), CaptureOutcome::Captured);
    }
    // Rewind: position back to 0, audio still flowing.
    let (_, view) = block(0, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.cycle_wrap = true;
    context.new_pass = true;
    assert_eq!(
        capture.on_block_with_context(view, context),
        CaptureOutcome::Captured,
        "回卷首块必须写入"
    );
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2, "回卷必须另起一段");
    assert_eq!(sealed[1].origin, 0, "新一圈从回卷点开始");
}

/// Every segment of every lap carries the loop region end. Projection groups by
/// `(loop_start, loop_end)`, and capacity splits inherit the same identity, so each segment
/// needs the end.
#[test]
fn a_loop_pass_records_loop_end_on_every_segment() {
    let mut capture = started(64, 2);
    for (index, start) in [0_i64, 4].into_iter().enumerate() {
        let (_, view) = block(start, 4, 48_000.0);
        let mut context = ctx(ProcessStream::Realtime, true, false, true);
        context.cycle_start = Some(0);
        context.cycle_end = Some(8);
        context.new_pass = index == 0;
        assert_eq!(
            capture.on_block_with_context(view, context),
            CaptureOutcome::Captured
        );
    }
    // Second lap: rewind to the same region start.
    let (_, view) = block(0, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.cycle_start = Some(0);
    context.cycle_end = Some(8);
    context.cycle_wrap = true;
    context.new_pass = true;
    assert_eq!(
        capture.on_block_with_context(view, context),
        CaptureOutcome::Captured
    );
    let sealed = capture.finish(ClosedReason::Stopped);
    assert!(sealed.len() >= 2, "两圈必须各自成段");
    for segment in &sealed {
        assert_eq!(segment.loop_start, Some(0));
        assert_eq!(segment.loop_end, Some(8), "每一段都必须带区域终点");
    }
}

/// Redelivery of the same range while stopped must still be skipped (the counter-example of the
/// previous test).
#[test]
fn a_repeat_without_live_audio_is_still_skipped() {
    let mut capture = started(16, 2);
    for start in [0, 4, 8] {
        let (_, view) = block(start, 4, 48_000.0);
        capture.on_block(view);
    }
    let (_, view) = block(4, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, false);
    context.phase = TransportPhase::Rolling;
    context.advancing = false;
    assert_eq!(
        capture.on_block_with_context(view, context),
        CaptureOutcome::Repeated,
        "没有音频流动的证据时，落在段内部的同一区间就是重复"
    );
}

/// Without cycle metadata, rewinding to an existing segment's start is evidence of the same loop
/// region. Only that start counts: it is the only checkable geometry; any position in the middle
/// is a user seek.
#[test]
fn a_backward_jump_to_an_existing_origin_marks_a_loop_region() {
    let mut capture = started(64, 2);
    let (_, view) = block(100, 8, 48_000.0);
    assert_eq!(
        capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true)),
        CaptureOutcome::Captured
    );
    let (_, view) = block(100, 4, 48_000.0);
    assert_eq!(
        capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true)),
        CaptureOutcome::Captured
    );
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2);
    assert_eq!(sealed[1].origin, 100);
    assert_eq!(sealed[1].loop_start, Some(100));
    assert_eq!(sealed[1].loop_end, Some(108));
}

/// Rewinding to a new position is not a loop and must not invent a region.
#[test]
fn a_backward_jump_to_a_new_position_does_not_claim_a_loop() {
    let mut capture = started(64, 2);
    let (_, view) = block(100, 8, 48_000.0);
    assert_eq!(
        capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true)),
        CaptureOutcome::Captured
    );
    let (_, view) = block(50, 4, 48_000.0);
    assert_eq!(
        capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true)),
        CaptureOutcome::Captured
    );
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2);
    assert_eq!(sealed[1].loop_start, None);
    assert_eq!(sealed[1].loop_end, None);
}

/// A small gap at the end of the start window must not clear the loop identity: bookkeeping
/// rounding after a pinned window is not "jumped elsewhere", and clearing `loop_start` would
/// split one lap into two groups.
#[test]
fn a_small_start_window_gap_keeps_the_loop_identity() {
    let mut capture = started(64, 2);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.cycle_start = Some(0);
    context.new_pass = true;
    let (_, view) = block(0, 4, 48_000.0);
    capture.on_block_with_context(view, context);

    // Bookkeeping rounding: expected 4, actual 8, one block apart.
    let (_, view) = block(8, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.cycle_start = Some(0);
    capture.on_block_with_context(view, context);

    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2);
    assert_eq!(sealed[0].loop_start, Some(0));
    assert_eq!(
        sealed[1].loop_start,
        Some(0),
        "块级缺口不是 seek，循环身份必须保留"
    );
}

/// A really large jump (seek elsewhere) still leaves the loop pass.
#[test]
fn a_large_jump_leaves_the_loop_pass() {
    let mut capture = started(64, 2);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.cycle_start = Some(0);
    context.new_pass = true;
    let (_, view) = block(0, 4, 48_000.0);
    capture.on_block_with_context(view, context);

    let (_, view) = block(1_000, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.cycle_start = Some(0);
    capture.on_block_with_context(view, context);

    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed[1].loop_start, None, "大跳跃必须退出循环组");
}

/// A small resync gap at start of playback is bridged with silence without opening a new segment.
#[test]
fn a_resync_gap_is_bridged_into_one_segment() {
    let mut capture = started(64, 2);
    let (_, view) = block(0, 4, 48_000.0);
    capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true));

    // The host's recovered position is 12 frames after our own bookkeeping end.
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.resync = true;
    context.resync_limit_frames = 100;
    let (_, view) = block(16, 4, 48_000.0);
    capture.on_block_with_context(view, context);

    assert_eq!(capture.resync_bridged_frames, 12);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "记账纠正不能把 take 切成两段");
    assert_eq!(sealed[0].span(), 0..20);
}

/// A backward resync correction trims the over-counted tail and continues the same segment.
#[test]
fn a_backward_resync_continues_the_same_segment() {
    let mut capture = started(64, 2);
    let (_, view) = block(0, 16, 48_000.0);
    capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true));

    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.resync = true;
    context.resync_limit_frames = 100;
    let (_, view) = block(8, 4, 48_000.0);
    capture.on_block_with_context(view, context);

    assert!(capture.overhang_trimmed_frames >= 8);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "向后纠正不能把 take 切成两段");
    assert_eq!(sealed[0].span(), 0..12);
}

/// A real seek is not swallowed by resync bridging.
#[test]
fn a_real_seek_still_starts_a_new_segment() {
    let mut capture = started(64, 2);
    let (_, view) = block(0, 4, 48_000.0);
    capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true));

    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.resync = true;
    context.resync_limit_frames = 10;
    let (_, view) = block(1_000, 4, 48_000.0);
    capture.on_block_with_context(view, context);

    assert_eq!(capture.resync_bridged_frames, 0);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2, "超出纠正上限的跳跃仍然另起一段");
}

/// When the start window wrote nothing, the resync fallback bridges one segment from the window
/// anchor. T1 usually makes parked blocks contiguous, but some host shapes leave `expected_next`
/// at `None`; the old behaviour started the segment at the recovered position and lost the whole
/// window. The fallback anchors on [`Capture::window_anchor`] (earliest parked bookkeeping
/// position) and fills the span to the host position with silence.
#[test]
fn an_untracked_start_window_is_bridged_from_the_window_anchor() {
    let mut capture = started(64, 2);
    // Window blocks: `paused` means no strong evidence; `phase == Start` no weak evidence, so
    // only parked. The recorded anchor is 0.
    for start in [0, 4, 8] {
        let (_, view) = block(start, 4, 48_000.0);
        let mut context = ctx(ProcessStream::Realtime, false, false, false);
        context.phase = TransportPhase::Start;
        capture.on_block_with_context(paused(view), context);
    }
    assert_eq!(capture.window_anchor, Some(0), "暂存要记下最早记账位置");

    // Simulate "nothing ever written": roll the committed write back to `expected_next == None`
    // (built directly to pin the fallback).
    capture.expected_next = None;
    capture.active = None;
    // These parked blocks come from the advancing phase (`Rolling`); only such parking may be
    // bridged later, see `window_rolled`.
    capture.window_rolled = true;

    // The host position recovers to 16, `kPlaying` goes to 1, marked as a bookkeeping correction.
    let (_, view) = block(16, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.phase = TransportPhase::Rolling;
    context.resync = true;
    context.resync_limit_frames = 64;
    capture.on_block_with_context(view, context);

    assert_eq!(
        capture.bridged_window_blocks, 1,
        "整段窗口必须由 resync 兜底补出一个段"
    );
    assert!(
        capture.resync_bridged_frames >= 16,
        "锚点 0 到宿主位置 16 的 16 帧必须被静音补齐（实测 {}）",
        capture.resync_bridged_frames
    );
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "兜底不得把 take 切成两段");
    assert_eq!(sealed[0].span().start, 0, "段必须从窗口锚点开始");
    assert!(
        sealed[0].span().end >= 16,
        "段必须覆盖宿主恢复后的位置（实测 {:?}）",
        sealed[0].span()
    );
}
/// With the whole window unwritten, the fallback does not depend on the host's `resync`
/// evidence: `resync` comes from stream-level position regress and stays false when the host pins
/// the position and gives no `continuous`/`music`, exactly the shape of "window not written".
/// The criterion is now the capture's own state (nothing written + parked blocks in the
/// advancing phase).
#[test]
fn an_untracked_start_window_bridges_without_a_resync_flag() {
    let mut capture = started(64, 2);
    // Build "window unwritten": three blocks parked (anchor 0), all pendings dropped for
    // discontinuity, `expected_next` still None; `window_rolled` marks them as advancing phase.
    for start in [0, 4, 8] {
        let (_, view) = block(start, 4, 48_000.0);
        let mut context = ctx(ProcessStream::Realtime, false, false, false);
        context.phase = TransportPhase::Start;
        capture.on_block_with_context(paused(view), context);
    }
    capture.expected_next = None;
    capture.active = None;
    capture.window_anchor = Some(0);
    capture.window_pending_frames = 12;
    capture.window_rolled = true;

    // The host position recovers to 16; this block has **no** `resync` mark (`last_source` is
    // still Project).
    let (_, view) = block(16, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.phase = TransportPhase::Rolling;
    context.resync = false;
    context.resync_limit_frames = 0;
    capture.on_block_with_context(view, context);

    assert_eq!(
        capture.bridged_window_blocks, 1,
        "没有 resync 标记也必须补出窗口（上限取实际暂存过的帧数）"
    );
    assert!(capture.resync_bridged_frames >= 16);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "兜底不得把 take 切成两段");
    assert_eq!(sealed[0].span().start, 0);
}

/// Parked blocks sitting at the cursor take no part in bridging: the user pressed record with
/// the host at 0 and then started at 20; the three repeated deliveries at 0 have no advancing
/// phase, are not playback time and must never be filled into the material.
#[test]
fn standby_stashes_never_bridge_into_the_take() {
    let mut capture = started(64, 2);
    for _ in 0..3 {
        let (_, view) = block(0, 4, 48_000.0);
        let mut context = ctx(ProcessStream::Realtime, false, false, false);
        context.phase = TransportPhase::Start;
        capture.on_block_with_context(paused(view), context);
    }
    assert!(!capture.window_rolled, "待命阶段的暂存不算推进");
    let (_, view) = block(20, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, false);
    context.resync = false;
    capture.on_block_with_context(view, context);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1);
    assert_eq!(
        sealed[0].span(),
        20..24,
        "素材起点必须是宿主起播的位置，而不是按下录制时的停位"
    );
}

/// Leading silence must still land when lookbehind commits the first block. Round 15 consumed it
/// only in `write_block`'s `first_segment` branch (needs `active.is_none()`), but VEGAS's normal
/// shape is "first block parked, second block promoted to active by `commit_pending`", where
/// `active` already exists. This drives the weak-evidence (`playing=false`) shape and pins
/// "consume at commit".
#[test]
fn a_pinned_silent_lead_in_survives_the_lookbehind_commit() {
    let mut capture = started(1024, 4);
    // Block 1: content at P+8 with 8 silent frames before it; no kPlaying (weak evidence).
    let (_, view) = block(8, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, false, false, true);
    context.phase = TransportPhase::Rolling;
    context.preceding_silent_frames = 8;
    assert_eq!(
        capture.on_block_with_context(paused(view), context),
        CaptureOutcome::NotPlaying,
        "弱证据的第一块只暂存"
    );
    // Block 2 is contiguous with block 1: lookbehind commits block 1, block 2 continues.
    let (_, view) = block(12, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, false, false, true);
    context.phase = TransportPhase::Rolling;
    capture.on_block_with_context(paused(view), context);

    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "lookbehind 提交不得把 take 切成两段");
    // T15: leading silence is only **recorded**, never prepended (prepending 8 zero frames
    // would cover host audio at full weight). The segment starts at the **content start**
    // (8..12) and `pre_roll_frames` stays a diagnostic.
    assert_eq!(
        sealed[0].span(),
        8..16,
        "段必须从内容起点开始：没录到的那一段不许被写成零并宣称覆盖"
    );
    assert_eq!(capture.pre_roll_frames, 8, "漏掉的帧数必须仍然可诊断");
    assert_eq!(
        sealed[0].planes[0][..4],
        block(8, 4, 48_000.0).0[..],
        "段首必须直接是内容，不得先垫一段零"
    );
}

/// A rising edge long after stopping must not take the stopped silence as leading silence.
/// While the user rests at the cursor the host also redelivers silence, which is not playback
/// time; `discard_pre_roll` separates the two.
#[test]
fn a_rising_edge_after_a_long_stop_discards_the_stopped_silence() {
    let mut capture = started(1024, 4);
    // Stopped: position pinned at 20, the same silent block repeated, leading accumulates to 8.
    for _ in 0..2 {
        let (_, view) = block(20, 4, 48_000.0);
        let mut context = ctx(ProcessStream::Realtime, false, false, false);
        context.phase = TransportPhase::Start;
        context.preceding_silent_frames = 8;
        capture.on_block_with_context(paused(view), context);
    }
    // Rising edge: the leading value must be voided explicitly (the upper layer zeroes
    // `preceding` and sets the discard bit).
    let (_, view) = block(20, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, false);
    context.phase = TransportPhase::Rolling;
    context.playing_rising = true;
    context.preceding_silent_frames = 0;
    context.discard_pre_roll = true;
    capture.on_block_with_context(view, context);
    let (_, view) = block(24, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.phase = TransportPhase::Rolling;
    capture.on_block_with_context(view, context);

    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(
        sealed[0].span(),
        20..28,
        "素材起点必须是起播位置，停播静音不得被补进来"
    );
    assert_eq!(capture.pre_roll_frames, 0);
}

/// The start window's leading silence is only recorded, never prepended. Rounds 15/16 padded
/// the segment head with zeros so coverage matched the playback start, but the render side
/// outputs coverage at weight 1.0, so those zeros covered host audio ("silence 0.4 s, click").
/// Now the segment starts at the content start, the unrecorded span plays as host audio, and
/// the missed frames go to `pre_roll_frames`: do not claim coverage we did not record.
#[test]
fn a_pinned_silent_lead_in_is_recorded_but_not_prepended() {
    let mut capture = started(1024, 4);
    // The first content block is at P+8 with 8 silent frames before it.
    let (_, view) = block(8, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.phase = TransportPhase::Rolling;
    context.preceding_silent_frames = 8;
    capture.on_block_with_context(view, context);
    let (_, view) = block(12, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.phase = TransportPhase::Rolling;
    capture.on_block_with_context(view, context);

    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "前导静音不得把 take 切成两段");
    assert_eq!(
        sealed[0].span(),
        8..16,
        "段必须从内容起点开始：没录到的那一段不许被写成零并宣称覆盖"
    );
    assert_eq!(
        capture.pre_roll_frames, 8,
        "漏掉的帧数必须仍然可诊断（它决定下一轮要不要继续查采集）"
    );
}

/// A few frames of difference after a pinned range are bookkeeping corrections, not a new
/// segment. `resync` alone is not enough: without a `kPlaying` rising edge `last_source` stays
/// Project and the rounding difference would read as `Gap`, splitting the take into two clips.
#[test]
fn a_small_pinned_resync_does_not_split_the_take() {
    let mut capture = started(64, 2);
    let (_, view) = block(0, 4, 48_000.0);
    capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true));

    let (_, view) = block(7, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.resync = false;
    context.resync_limit_frames = 64;
    context.counted = true;
    capture.on_block_with_context(view, context);

    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "小差值不得另起一段");
    assert_eq!(sealed[0].span(), 0..11);
    assert_eq!(capture.gaps, 0, "记账纠正不是 Gap");
}

/// T13: a backward resync correction must fade out before the trimmed boundary. It used to only
/// `truncate`, leaving a full-scale last frame followed by a fade-in from zero, a step baked into
/// the snapshot and heard as a click; forward correction already paired a fade.
#[test]
fn a_backward_resync_fades_before_it_trims() {
    let mut capture = started(64, 2);
    let (_, view) = block(0, 8, 48_000.0);
    assert_eq!(
        capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true)),
        CaptureOutcome::Captured
    );

    // The host position is 4 frames behind our count: correct back to 4 and trim 4..8.
    let (_, view) = block(4, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.resync_limit_frames = 64;
    context.counted = true;
    capture.on_block_with_context(view, context);

    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "纠正不是 seek，不得另起一段");
    assert_eq!(sealed[0].span(), 0..8);
    let plane = &sealed[0].planes[0];
    assert_eq!(
        plane[3], 0.0,
        "边界前的最后一帧必须已经淡到零（原值是 3/1024）"
    );
    assert!(
        plane[2] < 2.0 / 1024.0 * 0.5,
        "边界前的整段淡出必须真的衰减：{}",
        plane[2]
    );
}
