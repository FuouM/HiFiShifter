use super::*;
use std::sync::atomic::AtomicU64;

fn sequence() -> AtomicU64 {
    AtomicU64::new(0)
}

/// **Criterion: feeding 30 s of audio in 1/1000 of the wall time => a render.** Field case:
/// VEGAS Render As fed 1,520,704 frames (31.68 s) in 365 ms (~4,165x realtime) with
/// `kOffline` false throughout.
#[test]
fn a_fast_feed_is_a_render() {
    let pass = ProcessingPass::default();
    assert_eq!(pass.pass_kind(), CapturePassKind::Realtime);
    // 48,000 x 30 frames = 30 s of audio in a 250 ms window => 120x realtime.
    pass.note_feed_progress(48_000 * 30, 48_000.0, false, false);
    std::thread::sleep(std::time::Duration::from_millis(260));
    pass.note_feed_progress(48_000, 48_000.0, false, false);
    assert_eq!(pass.pass_kind(), CapturePassKind::Render);
    assert!(pass
        .feed_speed()
        .is_some_and(|speed| speed > RENDER_SPEED_X));
}

/// **Criterion: realtime playback is not a render.** Misjudging it mutes output while
/// recording, so `kPlaying=1` must pin the verdict back to realtime.
#[test]
fn a_realtime_feed_is_not_a_render() {
    let pass = ProcessingPass::default();
    for _ in 0..40 {
        pass.note_feed_progress(48_000, 48_000.0, false, true);
    }
    std::thread::sleep(std::time::Duration::from_millis(260));
    pass.note_feed_progress(48_000, 48_000.0, false, true);
    assert_eq!(pass.pass_kind(), CapturePassKind::Realtime);
}

/// **Criterion: no playing flag but more than 1 s already fed => a render.**
#[test]
fn a_long_silent_feed_without_k_playing_is_a_render() {
    let pass = ProcessingPass::default();
    // 1 s = 48,000 frames; feed 2 s.
    pass.note_feed_progress(48_000, 48_000.0, false, false);
    assert_eq!(pass.pass_kind(), CapturePassKind::Realtime);
    pass.note_feed_progress(48_000, 48_000.0, false, false);
    pass.note_feed_progress(48_000, 48_000.0, false, false);
    assert_eq!(pass.pass_kind(), CapturePassKind::Render);
}

/// Host says offline => a render at once, no speed evidence needed.
#[test]
fn an_offline_host_is_a_render_immediately() {
    let pass = ProcessingPass::default();
    pass.note_feed_progress(960, 48_000.0, true, false);
    assert_eq!(pass.pass_kind(), CapturePassKind::Render);
}

#[allow(clippy::too_many_arguments)]
fn feed(
    pass: &ProcessingPass,
    sequence: &AtomicU64,
    raw: i64,
    frames: usize,
    fingerprint: u64,
    silent: bool,
    playing: bool,
    phase_before: SessionPhase,
    capture_started: bool,
    origin: Option<i64>,
    music: Option<f64>,
) -> PreviewDecision {
    pass.note_preview_block(
        0,
        raw,
        frames,
        48_000.0,
        fingerprint,
        silent,
        playing,
        true,
        phase_before,
        capture_started,
        0,
        origin,
        music,
        Some(120.0),
        false,
        0,
        false,
        sequence,
    )
}

fn candidate_block(
    pass: &ProcessingPass,
    sequence: &AtomicU64,
    raw: i64,
    fingerprint: u64,
) -> PreviewDecision {
    feed(
        pass,
        sequence,
        raw,
        1_200,
        fingerprint,
        false,
        false,
        SessionPhase::Paused,
        false,
        None,
        None,
    )
}

#[test]
fn candidate_starts_on_the_first_block_without_taking_over_the_clock() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let decision = candidate_block(&pass, &sequence, 3_378_000, 1);
    assert_eq!(decision, PreviewDecision::None, "候选首块仍走实时路径");
    assert_eq!(pass.phase(), PreviewPhase::Candidate);
    assert!(pass.is_preview());
    assert_eq!(pass.origin_raw(), Some(3_378_000));
    assert_eq!(pass.cursor_frames(), 0);
}

#[test]
fn candidate_confirms_after_three_quarters_of_a_second() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let mut confirmed = None;
    for index in 0..45 {
        if let PreviewDecision::Block(block) =
            candidate_block(&pass, &sequence, 3_378_000, index as u64 + 1)
        {
            confirmed = Some(block);
            break;
        }
    }
    let block = confirmed.expect("0.75 s 之后必须确认预览");
    assert!(block.new_pass);
    assert_eq!(block.rebase_frames, -3_378_000);
    // Confirmed at block 30 (index 29), which starts at 29 * 1200 = 34,800.
    assert_eq!(block.local_start, 34_800);
    assert_eq!(pass.phase(), PreviewPhase::Active);
    assert_eq!(pass.cursor_frames(), 36_000);
}

#[test]
fn candidate_survives_a_repeated_half_second_loop() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    for index in 0..40 {
        let _ = feed(
            &pass,
            &sequence,
            3_378_000,
            1_200,
            (index % 20) as u64,
            false,
            false,
            SessionPhase::Paused,
            false,
            None,
            None,
        );
    }
    assert_eq!(pass.phase(), PreviewPhase::Active);
    assert_eq!(pass.cursor_frames(), 48_000);
}

#[test]
fn candidate_uses_first_raw_when_origin_is_unknown() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let _ = candidate_block(&pass, &sequence, 3_378_000, 1);
    assert_eq!(pass.origin_raw(), Some(3_378_000));
    assert_eq!(pass.cursor_frames(), 0);
}

#[test]
fn candidate_uses_the_event_origin_when_valid() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let _ = feed(
        &pass,
        &sequence,
        3_378_000,
        1_200,
        0,
        false,
        false,
        SessionPhase::Paused,
        false,
        Some(2_880_000),
        None,
    );
    assert_eq!(pass.origin_raw(), Some(2_880_000));
    assert_eq!(pass.cursor_frames(), 498_000);
}

#[test]
fn candidate_rejects_a_stale_zero_origin() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let _ = feed(
        &pass,
        &sequence,
        3_378_000,
        1_200,
        0,
        false,
        false,
        SessionPhase::Paused,
        false,
        Some(0),
        Some(28_635.0),
    );
    assert_eq!(pass.origin_raw(), Some(3_378_000));
    assert_eq!(pass.cursor_frames(), 0);
}

#[test]
fn preview_survives_set_processing_false() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    for index in 0..40 {
        let _ = feed(
            &pass,
            &sequence,
            3_378_000,
            1_200,
            index,
            false,
            false,
            SessionPhase::Paused,
            false,
            None,
            None,
        );
    }
    let before = pass.cursor_frames();
    assert_eq!(before, 48_000);
    pass.suspend();
    assert!(pass.is_suspended_preview());
    pass.resume();
    assert_eq!(pass.phase(), PreviewPhase::Active);
    let block = match feed(
        &pass,
        &sequence,
        3_378_000,
        1_200,
        99,
        false,
        false,
        SessionPhase::Paused,
        false,
        None,
        None,
    ) {
        PreviewDecision::Block(block) => block,
        other => panic!("expected a block, got {other:?}"),
    };
    assert_eq!(block.local_start, before);
    assert_eq!(pass.cursor_frames(), before + 1_200);
}

#[test]
fn preview_ends_on_a_playing_edge() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    for index in 0..4 {
        let _ = feed(
            &pass,
            &sequence,
            3_378_000,
            1_200,
            index,
            false,
            false,
            SessionPhase::Paused,
            false,
            None,
            None,
        );
    }
    let decision = feed(
        &pass,
        &sequence,
        3_378_000,
        1_200,
        9,
        false,
        true,
        SessionPhase::Paused,
        false,
        None,
        None,
    );
    assert_eq!(decision, PreviewDecision::None);
    assert!(!pass.is_preview());
}

#[test]
fn preview_ends_when_raw_moves() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let _ = candidate_block(&pass, &sequence, 3_378_000, 1);
    let decision = feed(
        &pass,
        &sequence,
        3_379_200,
        1_200,
        2,
        false,
        false,
        SessionPhase::Paused,
        false,
        None,
        None,
    );
    assert_eq!(decision, PreviewDecision::None);
    assert!(!pass.is_preview());
}

#[test]
fn a_silent_candidate_ends_after_the_cap() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    for index in 0..200 {
        let _ = feed(
            &pass,
            &sequence,
            3_378_000,
            1_200,
            index,
            true,
            false,
            SessionPhase::Paused,
            false,
            None,
            None,
        );
        if !pass.is_preview() {
            return;
        }
    }
    panic!("a silent candidate must not grow forever");
}

#[test]
fn preview_ten_seconds_has_480k_frames() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    for index in 0..400 {
        let _ = feed(
            &pass,
            &sequence,
            3_378_000,
            1_200,
            index,
            false,
            false,
            SessionPhase::Paused,
            false,
            None,
            None,
        );
    }
    assert_eq!(pass.cursor_frames(), 480_000);
    assert_eq!(pass.phase(), PreviewPhase::Active);
}

#[test]
fn offline_cursor_starts_at_zero_and_advances_by_block_frames() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    assert_eq!(
        pass.note_offline_block(2, 1_500_000, 512, 48_000.0, &sequence)
            .map(|block| block.local_start),
        Some(0)
    );
    assert_eq!(
        pass.note_offline_block(2, 1_500_000, 512, 48_000.0, &sequence)
            .map(|block| block.local_start),
        Some(512)
    );
    assert_eq!(pass.cursor_frames(), 1_024);
    assert_eq!(
        pass.note_offline_block(0, 0, 512, 48_000.0, &sequence),
        None
    );
    assert!(!pass.is_active());
}

#[test]
fn processing_pass_ids_do_not_collide_with_transport_epochs() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let _ = pass.note_offline_block(2, 0, 512, 48_000.0, &sequence);
    let first = pass.pass_id();
    pass.end();
    let _ = pass.note_offline_block(2, 0, 512, 48_000.0, &sequence);
    let second = pass.pass_id();
    assert_ne!(first, second);
    assert_ne!(first & PROCESSING_PASS_BIT, 0);
    assert_ne!(second & PROCESSING_PASS_BIT, 0);
    assert!(first > 1 << 32);
}

// -- Render run (R-run-1 / R-run-2) --
//
// A wrong criterion repeats the rendered audio: every pass's local cursor starts at 0 and
// the output re-reads the first seconds. These cases pin the criterion itself.

fn tail(raw: i64, cursor: i64, pass_frames: i64) -> RenderRunTail {
    RenderRunTail {
        raw_start: raw,
        cursor_end: cursor,
        pass_frames,
        sample_rate: 48_000,
        block_frames: 512,
    }
}

/// Feeds one chunk: two 0.42 s blocks just meet candidate confirmation (0.75 s / at least 2).
fn feed_chunk(pass: &ProcessingPass, sequence: &AtomicU64, raw: i64, salt: u64) {
    for block in 0..2 {
        let _ = feed(
            pass,
            sequence,
            raw,
            20_000,
            salt * 16 + block + 1,
            false,
            false,
            SessionPhase::Paused,
            false,
            None,
            None,
        );
    }
}

#[test]
fn a_render_run_needs_a_previous_tail() {
    assert!(!render_run_continues(None, 0, 48_000.0));
}

/// **Regression: a chunk boundary is not a run boundary.** Every VEGAS chunk starts with
/// `setActive(0)` -> `setupProcessing` -> `setActive(1)` and `pass begin` has `local` 0, with
/// 4 s to 16.6 s between chunks; the old three gates (setActive ends, 2 s gap ends, 2 s
/// silence ends) made each chunk a new run, so the file replayed its first 0-1 s. Eight chunks
/// walk the whole path: same run id, monotonic cursor, each segment joins exactly.
#[test]
fn chunk_boundaries_do_not_break_the_run() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let mut raw = 720_000_i64;
    feed_chunk(&pass, &sequence, raw, 0);
    let run = pass.run_id();
    assert_eq!(
        pass.cursor_frames(),
        40_000,
        "第一个 chunk 必须写满两块的帧数"
    );
    for chunk in 1..8_u64 {
        // Chunk boundary: the pass ends (the hard form of host setProcessing(false)). The
        // cursor and the continuable tail must survive.
        pass.end();
        // The host advances the position by how much it rendered, then opens the next segment.
        raw += 40_000;
        feed_chunk(&pass, &sequence, raw, chunk);
        assert!(pass.continues_render_run(), "chunk {chunk} 必须续算");
        assert_eq!(pass.run_id(), run, "chunk {chunk} 不得开新 run");
        assert_eq!(
            pass.cursor_frames(),
            40_000 * (chunk as i64 + 1),
            "chunk {chunk} 的游标必须接着上一段走，不能归零"
        );
    }
}

/// **Softer chunk boundary: suspend only, the pass does not end.** Hosts often send
/// setProcessing(false) between chunks; the position advance equals this pass's consumption,
/// so writing simply continues (one fewer end-and-rebuild means one fewer block-loss window).
#[test]
fn a_suspended_chunk_boundary_does_not_even_end_the_pass() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let mut raw = 720_000_i64;
    feed_chunk(&pass, &sequence, raw, 0);
    let run = pass.run_id();
    let pass_id = pass.pass_id();
    for chunk in 1..4_u64 {
        pass.suspend();
        pass.resume();
        raw += 40_000;
        feed_chunk(&pass, &sequence, raw, chunk);
        assert_eq!(pass.run_id(), run);
        assert_eq!(pass.pass_id(), pass_id, "挂起-恢复不得开新 pass");
        assert_eq!(
            pass.cursor_frames(),
            40_000 * (chunk as i64 + 1),
            "挂起-恢复之后游标必须接着走"
        );
    }
}

#[test]
fn a_render_run_does_not_survive_a_sample_rate_change() {
    let previous = tail(0, 24_000, 24_000);
    assert!(!render_run_continues(Some(previous), 0, 44_100.0));
}

#[test]
fn a_pinned_host_position_continues_the_run() {
    // Preview inside an event: raw is constant, the position lives in the local cursor.
    let previous = tail(0, 24_000, 24_000);
    assert!(render_run_continues(Some(previous), 0, 48_000.0));
}

#[test]
fn a_contiguous_host_position_continues_the_run() {
    // The host advances by the frames the last segment consumed: the real VEGAS chunk shape.
    let previous = tail(24_000, 48_000, 24_000);
    assert!(render_run_continues(Some(previous), 48_000, 48_000.0));
}

#[test]
fn a_real_seek_starts_a_new_run() {
    let previous = tail(0, 48_000, 48_000);
    assert!(!render_run_continues(Some(previous), 48_000 * 30, 48_000.0));
}

/// **Regression: a playback rise means "this render ended".** The continuation test looks
/// only at position, and "user starts playing" can be position-continuous with "next render
/// segment"; playback is an explicit signal and must break the run.
#[test]
fn a_real_play_ends_the_run() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    feed_chunk(&pass, &sequence, 0, 0);
    let run = pass.run_id();
    // The next block arrives with kPlaying=1: real transport, not the next render segment.
    let decision = feed(
        &pass,
        &sequence,
        0,
        20_000,
        99,
        false,
        true,
        SessionPhase::Rolling,
        true,
        None,
        None,
    );
    assert_eq!(decision, PreviewDecision::None);
    assert!(!pass.is_preview(), "播放升起必须结束预览 pass");
    feed_chunk(&pass, &sequence, 0, 1);
    assert!(!pass.continues_render_run());
    assert_ne!(pass.run_id(), run, "播放之后必须开新 run");
}

/// **Regression: an unexplained position jump ends the run.**
#[test]
fn an_unexplained_jump_ends_the_run() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    feed_chunk(&pass, &sequence, 0, 0);
    let run = pass.run_id();
    pass.end();
    // Jumped 5 s while the last pass consumed only 40,000 frames: not "the next segment".
    feed_chunk(&pass, &sequence, 48_000 * 5, 1);
    assert!(!pass.continues_render_run());
    assert_ne!(pass.run_id(), run);
}

/// **Regression: rendering the same range twice must not merge into one run.** The second
/// render's first block position equals the first's last block (same start/end), so the
/// "position pinned" branch would call it a continuation and the new file would start
/// mid-way. `end_run` drops the tail when the user stops; this pins that action.
#[test]
fn two_renders_of_the_same_range_do_not_merge() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    feed_chunk(&pass, &sequence, 0, 0);
    let run = pass.run_id();
    pass.end_run("stop");
    feed_chunk(&pass, &sequence, 0, 1);
    assert!(!pass.continues_render_run());
    assert_ne!(pass.run_id(), run);
    assert_eq!(pass.cursor_frames(), 40_000, "新 run 必须从 0 起算");
}

/// **Regression: the "play" `run end` line is deferred to a non-realtime thread.** That end
/// happens on the host audio thread (start of playback interrupts a frozen preview), where
/// `format!` + `log::info!` allocate and take the log lock, which RT discipline forbids. The
/// audio thread only stores the readout in a pending slot; a reader of `take_pending_end_log`
/// (call site or session actor heartbeat) prints it, and each line can be taken only once.
#[test]
fn the_play_end_line_is_deferred_to_a_non_realtime_reader() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let mut confirmed = None;
    for index in 0..45 {
        if let PreviewDecision::Block(_) =
            candidate_block(&pass, &sequence, 3_378_000, index as u64 + 1)
        {
            confirmed = Some(());
            break;
        }
    }
    confirmed.expect("0.75 s 之后必须确认预览");
    assert!(pass.is_preview());
    pass.end_run("play");
    let line = pass
        .take_pending_end_log()
        .expect("音频线程结束的 run 必须留下待发行");
    assert!(line.starts_with("[capture] run end id="), "{line}");
    assert!(line.contains(" reason=play"), "{line}");
    assert!(
        !line.contains("first_block=none"),
        "确认过的 pass 写过块账，first_block 不该是 none：{line}"
    );
    assert!(
        pass.take_pending_end_log().is_none(),
        "一条待发行只能被取走一次"
    );
}

/// `end_run` of a non-preview pass produces no pending line (as before, no log).
#[test]
fn a_non_preview_end_run_leaves_no_pending_line() {
    let pass = ProcessingPass::default();
    pass.end_run("stop");
    assert!(pass.take_pending_end_log().is_none());
}

/// **Fallback: more passes than the cap opens a new run.**
#[test]
fn passes_are_capped() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    feed_chunk(&pass, &sequence, 0, 0);
    let run = pass.run_id();
    let mut raw = 0_i64;
    let mut restarted = None;
    for index in 1..=(RENDER_RUN_MAX_PASSES + 2) {
        pass.end();
        raw += 40_000;
        feed_chunk(&pass, &sequence, raw, index as u64);
        if pass.run_id() != run {
            restarted = Some(index);
            break;
        }
    }
    assert!(
        restarted.is_some(),
        "超过 {RENDER_RUN_MAX_PASSES} 个 pass 之后必须开新 run"
    );
}

#[test]
fn consecutive_offline_passes_with_a_pinned_raw_share_one_run() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let _ = pass.note_offline_block(2, 0, 512, 48_000.0, &sequence);
    let first_run = pass.run_id();
    pass.end();
    let _ = pass.note_offline_block(2, 0, 512, 48_000.0, &sequence);
    assert!(pass.continues_render_run());
    assert_eq!(pass.run_id(), first_run);
}

#[test]
fn a_seek_between_offline_passes_starts_a_new_run() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let _ = pass.note_offline_block(2, 0, 512, 48_000.0, &sequence);
    let first_run = pass.run_id();
    pass.end();
    let _ = pass.note_offline_block(2, 48_000 * 30, 512, 48_000.0, &sequence);
    assert!(!pass.continues_render_run());
    assert_ne!(pass.run_id(), first_run);
}

#[test]
fn invalidating_a_run_breaks_the_continuation() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    let _ = pass.note_offline_block(2, 0, 512, 48_000.0, &sequence);
    pass.end();
    pass.invalidate_render_run();
    let _ = pass.note_offline_block(2, 0, 512, 48_000.0, &sequence);
    assert!(!pass.continues_render_run());
}

/// **Two silence thresholds:** 2 s to finish when no run is active; 30 s while a run is open
/// (between chunks).
#[test]
fn a_quiet_preview_only_waits_long_when_a_run_is_open() {
    assert_eq!(preview_idle_limit(false), PREVIEW_QUIET_MS);
    assert_eq!(preview_idle_limit(true), RENDER_RUN_IDLE_MS);
    // The longest field chunk gap is 16.6 s; the threshold must exceed it (constant compare).
    const { assert!(RENDER_RUN_IDLE_MS > 16_600) };
}
