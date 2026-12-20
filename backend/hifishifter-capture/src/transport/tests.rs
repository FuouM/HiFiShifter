use super::*;

/// 一块"宿主报了播放"的普通块。
fn input(playing: bool, rising: bool, frames: u32) -> SessionInput {
    SessionInput {
        playing,
        playing_rising: rising,
        recording_rising: false,
        host_reset: false,
        offline: false,
        frames,
        // 普通块：位置在动（不钉住）、有内容、没在录。
        pinned: false,
        signal: true,
        armed: false,
        raw_start: 0,
        had_previous: true,
    }
}

/// 一块"宿主不报传输、位置钉住、但喂来彼此不同的音频"的块。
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

/// 问题 1 的直接回归：pre-roll 打开 Starting，kPlaying 上升沿进入 Rolling
/// **不得**递增 epoch，否则 HostClock 会把它当成新会话而跳过域切换。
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

// ── 钉住的喂入流（VEGAS 渲染复读的回归）──────────────────────────

/// **回归：一条钉住的时间轴只被认出一次，而且从此不再重锚。**
///
/// 【现场原形】VEGAS `Render As` 的产物是"前一秒复读 31 遍"。根因不是渲染 run，
/// 而是起点窗口每秒重开一次 ⇒ 每块都开新 epoch ⇒ 位置每 1.024 s 被拉回 raw_start。
#[test]
fn a_pinned_feed_is_promoted_once_and_never_re_anchors() {
    let mut session = TransportSession::with_rate(48_000.0);
    // 4 秒、48 kHz、块长 960（= 20 ms），与 VEGAS 现场同量级。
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

/// **回归：宿主重新报传输 ⇒ 回到 Transport。**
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

/// **回归：起点窗口是一次性的。**
#[test]
fn the_start_window_is_spent_once() {
    let mut session = TransportSession::with_rate(48_000.0);
    let first = session.observe(input(false, true, 960));
    assert!(first.start_window_open);
    // 2 秒的 kPlaying=0：信号为假（静音），所以不会被提级成喂入流。
    let mut silent = pinned_block(960);
    silent.signal = false;
    // 前 1 秒是**同一个**窗口（50 块 × 960 = 48 000 帧），之后必须彻底关上。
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

/// **回归：输入监听不算时间轴。**
///
/// 【为什么】宿主没播、位置钉住、内容全静音时，那块音频不是"播放时间" —— 它是
/// 输入监听的回路。把它当成时间轴就等于凭空发明时间。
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

/// **回归：录制中绝不提级。**
///
/// 【为什么】录制的时间只能来自宿主。提级会让"宿主没播"的那一段变成会走动的时间，
/// 用户录到的就是一段凭空的静音。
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

/// **回归：停播反复送同一份内容不是时间轴（FL Studio 形状）。**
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

/// 第一块"钉住但有信号"，并且合成一个起播上升沿（与 `playback` 侧一致）。
fn pinned_block_with_rising(frames: u32) -> SessionInput {
    SessionInput {
        playing_rising: true,
        ..pinned_block(frames)
    }
}

/// **不变量：钉住喂入流的走带位置从 0 起，宿主播放头只作诊断。**
///
/// 【为什么钉死】VEGAS Render As 把 `projectTimeSamples` 留在**最后播放/停止**的
/// 位置（现场 r3 = 893720 = 18.62 s）。它既不是工程起点，也不参与换算 —— 工程
/// 位置由 `project_map` 从片段位置给出（见 `project_map::tests`）。
#[test]
fn a_pinned_feed_starts_at_tape_zero_regardless_of_the_host_playhead() {
    const RAW: i64 = 893_720;
    let mut session = TransportSession::with_rate(48_000.0);
    let mut first = pinned_block(1200);
    // 起点窗口由"kPlaying 还来不及置位、但音频已经在流动"打开（见 playback.rs）。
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

/// **不变量：提级那一刻走带位置是连续的。**
///
/// 【为什么这条是"起播 1 s 内错位"的接线端】此前候选块只计进 `frames` 而不被
/// 认成喂入域，于是第一次 `feed begin` 报出的位置是 0.489 s（23 488 帧）而不是 0
/// —— 提级那一刻位置从宿主域跳到自造域的 0.489 s，一次 0.5 s 的硬跳变。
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
        // 相邻两块的位置差恒等于块长 —— 提级那一块也不例外。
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

/// **不变量：宿主一报传输，喂入时间轴立刻结束并归零。**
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

/// **不变量：候选期间 raw 变了，就不是同一条钉住流。**
///
/// 【为什么它必须重开】宿主在预卷之后把播放头移到渲染起点，是正常形状。把两段
/// 接成一条，位置就从预卷的位置接着数 —— 那正是"偏移一个预卷长度"的来源。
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
    // 真实判据是「本块 raw 与上一块相同」；raw 变了就不是钉住块。
    moved.pinned = false;
    let decision = session.observe(moved);
    assert!(!decision.candidate, "raw 变了就不是同一条钉住流");
    assert_eq!(session.tape.frames, 0);
    assert_eq!(
        decision.tape_frames_before, 2_400,
        "本块之前的帧数是读数，不因归零而变"
    );
}

/// `TapeCursor` 只回答"已经喂进来多少帧"，没有第二个域。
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
