use super::*;

/// An ordinary block where the host reports playing.
fn input(playing: bool, rising: bool, frames: u32) -> SessionInput {
    SessionInput {
        playing,
        playing_rising: rising,
        recording_rising: false,
        host_reset: false,
        offline: false,
        frames,
        // Ordinary block: position moves (not pinned), has content, not recording.
        pinned: false,
        signal: true,
        armed: false,
        raw_start: 0,
        had_previous: true,
    }
}

/// A block where the host reports no transport and a pinned position but feeds distinct audio.
fn pinned_block(frames: u32) -> SessionInput {
    SessionInput {
        pinned: true,
        ..input(false, false, frames)
    }
}

#[test]
fn k_playing_zero_freezes_even_when_input_keeps_arriving() {
    let mut session = TransportSession::with_rate(48_000.0);
    session.observe(input(true, false, 512));
    let decision = session.observe(input(false, false, 512));
    assert_eq!(decision.phase, SessionPhase::Paused);
    assert!(!decision.transport_active);
    assert!(!decision.start_window_open);
}

#[test]
fn a_new_playing_edge_from_paused_is_a_new_epoch() {
    let mut session = TransportSession::with_rate(48_000.0);
    let first = session.observe(input(true, true, 512));
    assert!(first.new_epoch);
    session.observe(input(false, false, 512));
    let second = session.observe(input(true, true, 512));
    assert!(second.new_epoch, "每次重新起播都必须开新 epoch");
    assert_ne!(second.phase, SessionPhase::Paused);
}

/// Direct regression of issue 1: pre-roll opens Starting, and the `kPlaying` rising edge into
/// Rolling must not increment the epoch, else HostClock treats it as a new session and skips the
/// domain switch.
#[test]
fn starting_to_rolling_keeps_the_epoch() {
    let mut session = TransportSession::with_rate(48_000.0);
    let first = session.observe(input(false, true, 848));
    assert_eq!(first.phase, SessionPhase::Starting);
    assert!(first.new_epoch);
    let second = session.observe(input(true, true, 848));
    assert_eq!(second.phase, SessionPhase::Rolling);
    assert!(!second.new_epoch);
    assert!(second.transport_active);
}

#[test]
fn the_start_window_is_bounded_to_one_second() {
    let mut session = TransportSession::with_rate(48_000.0);
    let first = session.observe(input(false, true, 480));
    assert!(first.start_window_open);
    let mut last = first;
    for _ in 0..120 {
        last = session.observe(input(false, false, 480));
    }
    assert!(!last.transport_active, "超过 1 秒的 kPlaying=0 必须冻结");
}

#[test]
fn offline_blocks_always_advance_and_create_one_epoch() {
    let mut session = TransportSession::with_rate(48_000.0);
    let mut offline = input(false, false, 512);
    offline.offline = true;
    let first = session.observe(offline);
    assert!(first.new_epoch);
    assert!(first.transport_active);
    let second = session.observe(offline);
    assert!(!second.new_epoch);
    assert_eq!(second.phase, SessionPhase::OfflineRolling);
}

// Pinned feed streams (regression of the VEGAS render repeating).

/// Regression: a pinned timeline is recognized once and never re-anchored.
///
/// VEGAS `Render As` produced "the first second repeated 31 times": the start window reopened
/// every second, so every block opened a new epoch and the position was pulled back to
/// `raw_start` every 1.024 s.
#[test]
fn a_pinned_feed_is_promoted_once_and_never_re_anchors() {
    let mut session = TransportSession::with_rate(48_000.0);
    // 4 s, 48 kHz, block 960 (= 20 ms), same scale as the VEGAS field case.
    let mut decisions = Vec::new();
    decisions.push(session.observe(pinned_block_with_rising(960)));
    for _ in 0..199 {
        decisions.push(session.observe(pinned_block(960)));
    }
    let promoted = decisions.iter().filter(|d| d.promoted).count();
    assert_eq!(promoted, 1, "提级只许发生一次");
    let epochs = decisions.iter().filter(|d| d.new_epoch).count();
    assert_eq!(epochs, 1, "整段喂入只许有一个 epoch");
    assert!(
        decisions.iter().skip(1).all(|d| d.transport_active),
        "提级之后每一块都必须有权推进位置，否则渲染会出现洞"
    );
    assert_eq!(session.feed, FeedKind::Pinned);
    assert_eq!(session.session_frames, 200 * 960);
}

/// Regression: the host reports transport again => back to Transport.
#[test]
fn a_pinned_feed_ends_when_the_host_reports_transport_again() {
    let mut session = TransportSession::with_rate(48_000.0);
    session.observe(pinned_block_with_rising(960));
    for _ in 0..40 {
        session.observe(pinned_block(960));
    }
    assert_eq!(session.feed, FeedKind::Pinned);
    let decision = session.observe(input(true, true, 960));
    assert_eq!(
        decision.feed,
        FeedKind::Transport,
        "宿主报播放就必须以它为准"
    );
    assert!(!decision.promoted);
}

/// Regression: the start window is single-use.
#[test]
fn the_start_window_is_spent_once() {
    let mut session = TransportSession::with_rate(48_000.0);
    let first = session.observe(input(false, true, 960));
    assert!(first.start_window_open);
    // 2 s of `kPlaying=0`: signal is false (silence), so it is not promoted to a feed.
    let mut silent = pinned_block(960);
    silent.signal = false;
    // The first second is one window (50 blocks x 960 = 48 000 frames), then it must stay shut.
    for _ in 0..49 {
        assert!(session.observe(silent).start_window_open);
    }
    assert!(session.window_spent, "跑满 1 秒就是用掉了");
    for _ in 0..51 {
        assert!(!session.observe(silent).start_window_open);
    }
    assert!(session.window_spent);
    assert_eq!(session.epoch, 1, "整段只许有一个 epoch");
}

/// Regression: input monitoring is not a timeline. With the host stopped, a pinned position and
/// all-silent content, the audio is the input monitor loop; treating it as a timeline invents
/// time.
#[test]
fn input_monitoring_never_promotes() {
    let mut session = TransportSession::with_rate(48_000.0);
    let mut silent = pinned_block(960);
    silent.signal = false;
    session.observe(pinned_block_with_rising(960));
    for _ in 0..200 {
        let decision = session.observe(silent);
        assert!(!decision.promoted);
    }
    assert_eq!(session.feed, FeedKind::Transport);
}

/// Regression: never promote while recording. Recording time can only come from the host;
/// promotion would turn "host not playing" into moving time and record invented silence.
#[test]
fn a_recording_never_promotes() {
    let mut session = TransportSession::with_rate(48_000.0);
    let mut armed = pinned_block(960);
    armed.armed = true;
    let mut first = armed;
    first.playing_rising = true;
    session.observe(first);
    let mut advanced_frames = 0;
    for _ in 0..200 {
        let decision = session.observe(armed);
        assert!(!decision.promoted);
        if decision.transport_active {
            advanced_frames += 960;
        }
    }
    assert_eq!(session.feed, FeedKind::Transport);
    assert!(
        advanced_frames <= 48_000,
        "武装时只许走一个 1 秒窗口，之后必须冻结"
    );
}

/// Regression: resending the same content after stop is not a timeline (FL Studio shape).
#[test]
fn repeated_content_is_not_a_feed() {
    let mut session = TransportSession::with_rate(48_000.0);
    let mut repeated = pinned_block(960);
    repeated.signal = false;
    session.observe(pinned_block_with_rising(960));
    for _ in 0..200 {
        assert!(!session.observe(repeated).promoted);
    }
    assert_eq!(session.feed, FeedKind::Transport);
}

/// First block "pinned but with signal", with a synthesized start rising edge (as `playback`).
fn pinned_block_with_rising(frames: u32) -> SessionInput {
    SessionInput {
        playing_rising: true,
        ..pinned_block(frames)
    }
}

/// Invariant: a pinned feed's position starts at 0 and the host playhead is diagnostic only.
///
/// VEGAS Render As leaves `projectTimeSamples` at the last play/stop position (field r3 = 893720
/// = 18.62 s). It is neither the project start nor used in conversion; the project position
/// comes from `project_map` (see `project_map::tests`).
#[test]
fn a_pinned_feed_starts_at_tape_zero_regardless_of_the_host_playhead() {
    const RAW: i64 = 893_720;
    let mut session = TransportSession::with_rate(48_000.0);
    let mut first = pinned_block(1200);
    // The start window opens when `kPlaying` is not set yet but audio already flows (see
    // `playback.rs`).
    first.playing_rising = true;
    first.raw_start = RAW;
    let decision = session.observe(first);
    assert!(decision.candidate, "第一块必须被认成钉住候选");
    assert_eq!(decision.tape_frames_before, 0);
    assert_eq!(decision.feed, FeedKind::Transport, "0.5 s 之内还没提级");

    let mut promoted = None;
    for index in 1..=40u64 {
        let mut next = pinned_block(1200);
        next.raw_start = RAW;
        let decision = session.observe(next);
        if decision.promoted {
            promoted = Some((index, decision));
            break;
        }
    }
    let (index, decision) = promoted.expect("钉住喂入流必须在 0.5 s 内提级");
    assert_eq!(decision.feed, FeedKind::Pinned);
    assert_eq!(decision.tape_frames_before, index * 1200);
    assert_eq!(
        session.tape.frames,
        (index + 1) * 1200,
        "提级之后走带位置就是已喂帧数"
    );
    assert_eq!(session.tape.first_raw, RAW);
}

/// Invariant: the position is continuous at the moment of promotion.
///
/// Candidate blocks used to count only in `frames` and not in the feed domain, so the first
/// `feed begin` reported 0.489 s (23 488 frames) instead of 0: a 0.5 s hard jump at promotion.
#[test]
fn tape_cursor_starts_at_zero_after_promotion() {
    let mut session = TransportSession::with_rate(48_000.0);
    let mut first = pinned_block(960);
    first.playing_rising = true;
    let mut previous = session.observe(first);
    assert_eq!(previous.tape_frames_before, 0);
    let mut advanced = 960_u64;
    for _ in 0..200 {
        let decision = session.observe(pinned_block(960));
        // Adjacent positions always differ by the block length, including the promoting block.
        assert_eq!(
            decision.tape_frames_before, advanced,
            "走带位置必须逐块连续，提级不得跳变"
        );
        advanced += 960;
        previous = decision;
    }
    assert_eq!(previous.feed, FeedKind::Pinned);
    assert_eq!(session.tape.frames, 201 * 960);
}

/// Invariant: once the host reports transport, the feed timeline ends and resets to zero.
#[test]
fn a_pinned_feed_ends_when_the_host_reports_transport() {
    let mut session = TransportSession::with_rate(48_000.0);
    let mut first = pinned_block(1200);
    first.playing_rising = true;
    first.raw_start = 5_000;
    session.observe(first);
    for _ in 0..30 {
        let mut block = pinned_block(1200);
        block.raw_start = 5_000;
        session.observe(block);
    }
    assert_eq!(session.feed, FeedKind::Pinned);
    assert!(session.tape.frames > 0);

    let mut playing = input(true, true, 1200);
    playing.raw_start = 999_000;
    let decision = session.observe(playing);
    assert_eq!(decision.feed, FeedKind::Transport);
    assert_eq!(session.tape.frames, 0, "传输事件必须把走带位置归零");
    assert_eq!(session.tape.first_raw, NO_RAW);
}

/// Invariant: if raw changes during the candidate phase, it is not the same pinned stream.
///
/// The host moving the playhead to the render start after pre-roll is normal; joining the two
/// would count on from the pre-roll position, the source of an offset of one pre-roll length.
#[test]
fn a_pre_roll_that_changes_raw_restarts_the_tape_cursor() {
    let mut session = TransportSession::with_rate(48_000.0);
    let mut first = pinned_block(1200);
    first.playing_rising = true;
    first.raw_start = 100;
    session.observe(first);
    let mut next = pinned_block(1200);
    next.raw_start = 100;
    session.observe(next);
    assert_eq!(session.tape.frames, 2_400);

    let mut moved = pinned_block(1200);
    moved.raw_start = 48_000;
    // The real criterion is "raw equals the previous block"; a changed raw is not a pinned block.
    moved.pinned = false;
    let decision = session.observe(moved);
    assert!(!decision.candidate, "raw 变了就不是同一条钉住流");
    assert_eq!(session.tape.frames, 0);
    assert_eq!(
        decision.tape_frames_before, 2_400,
        "本块之前的帧数是读数，不因归零而变"
    );
}

/// `TapeCursor` only answers "how many frames fed so far"; there is no second domain.
#[test]
fn the_tape_cursor_counts_frames_and_nothing_else() {
    let mut cursor = TapeCursor::default();
    assert_eq!(cursor.frames, 0);
    assert_eq!(cursor.first_raw, NO_RAW);
    cursor.note_first_raw(893_720);
    cursor.note_first_raw(1_000);
    assert_eq!(cursor.first_raw, 893_720, "首块读数只记一次");
    assert_eq!(cursor.advance(960), 960);
    assert_eq!(cursor.advance(960), 1_920);
    cursor.reset();
    assert_eq!(cursor.frames, 0);
    assert_eq!(cursor.first_raw, NO_RAW);
}
