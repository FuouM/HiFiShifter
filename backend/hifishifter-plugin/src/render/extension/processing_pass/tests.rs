use super::*;
use std::sync::atomic::AtomicU64;

fn sequence() -> AtomicU64 {
    AtomicU64::new(0)
}

/// **判据：喂 30 秒音频只花 1/1000 的墙钟时间 ⇒ 这是渲染。**
///
/// 【现场原形】VEGAS Render As 把 1 520 704 帧（31.68 s）在 365 ms 内喂完
/// ≈ 4 165 倍实时，而 `kOffline` 全程为假。
#[test]
fn a_fast_feed_is_a_render() {
    let pass = ProcessingPass::default();
    assert_eq!(pass.pass_kind(), CapturePassKind::Realtime);
    // 250 ms 的窗口里喂进 48 000 × 30 帧 = 30 秒音频 ⇒ 120 倍实时。
    pass.note_feed_progress(48_000 * 30, 48_000.0, false, false);
    std::thread::sleep(std::time::Duration::from_millis(260));
    pass.note_feed_progress(48_000, 48_000.0, false, false);
    assert_eq!(pass.pass_kind(), CapturePassKind::Render);
    assert!(pass
        .feed_speed()
        .is_some_and(|speed| speed > RENDER_SPEED_X));
}

/// **判据：实时播放不是渲染。**
///
/// 【为什么这条必须有】把实时播放误判成渲染的代价是**录制中输出被静音** ——
/// 用户会听到"一按录制就没声音"。所以 `kPlaying=1` 必须直接把结论钉回实时。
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

/// **判据：不报播放、却已经喂满 1 秒以上 ⇒ 这是渲染。**
#[test]
fn a_long_silent_feed_without_k_playing_is_a_render() {
    let pass = ProcessingPass::default();
    // 1 秒 = 48 000 帧；喂 2 秒。
    pass.note_feed_progress(48_000, 48_000.0, false, false);
    assert_eq!(pass.pass_kind(), CapturePassKind::Realtime);
    pass.note_feed_progress(48_000, 48_000.0, false, false);
    pass.note_feed_progress(48_000, 48_000.0, false, false);
    assert_eq!(pass.pass_kind(), CapturePassKind::Render);
}

/// 宿主明说离线 ⇒ 立刻是渲染，不需要任何速度证据。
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
    // 第 30 块（index 29）确认：它从 29 * 1200 = 34,800 开始。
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

// ── 渲染 run（R-run-1 / R-run-2）────────────────────────────────────
//
// 判据判错的后果不是"慢一点"，而是**渲染出来的音频整段重复**：每个 pass 的本地
// 游标都从 0 开始，输出就一遍遍读前几秒。所以这些用例钉的是判据本身。

fn tail(raw: i64, cursor: i64, pass_frames: i64) -> RenderRunTail {
    RenderRunTail {
        raw_start: raw,
        cursor_end: cursor,
        pass_frames,
        sample_rate: 48_000,
        block_frames: 512,
    }
}

/// 喂一个 chunk：两块 0.42 s 的块刚好凑够候选确认（0.75 s / 至少 2 块）。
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

/// **回归：chunk 边界不是 run 边界。**
///
/// 【现场】VEGAS 的每个 chunk 都以一次 `setActive(0)` → `setupProcessing` →
/// `setActive(1)` 开头，`pass begin` 的 `local` 每次都是 0，而 chunk 之间隔着 4 s
/// 甚至 16.6 s。旧实现的三道闸（setActive 即结束、2 s 间隔即结束、2 s 静默即收尾）
/// 各判它一次，于是每个 chunk 都成了新 run —— 渲染文件就是"前 0~1 s 反复重放"。
/// 这条用八个 chunk 走完整条通路：run 号不变、游标单调、每段正好接上。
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
        // chunk 边界：pass 结束（宿主 setProcessing(false) 的**硬**形态）。
        // 游标与"可以延续的尾巴"都必须留下来。
        pass.end();
        // 宿主按"我渲染了多少"推进位置，然后开下一段。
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

/// **更软的一种 chunk 边界：只挂起，不结束 pass。**
///
/// 【为什么也要钉】宿主在 chunk 之间给的往往是 setProcessing(false)（只挂起）。
/// 这种情形下 pass 根本不该结束 —— 位置前移量与本 pass 的消费量相同，就直接接着写。
/// 少一次"结束再重建"，也就少一个丢块的窗口。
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
    // 事件内的预览：raw 恒为同一个数，位置全在本地游标里。
    let previous = tail(0, 24_000, 24_000);
    assert!(render_run_continues(Some(previous), 0, 48_000.0));
}

#[test]
fn a_contiguous_host_position_continues_the_run() {
    // 宿主按上一段消费的帧数前移 —— 这是 VEGAS chunk 的真实形状。
    let previous = tail(24_000, 48_000, 24_000);
    assert!(render_run_continues(Some(previous), 48_000, 48_000.0));
}

#[test]
fn a_real_seek_starts_a_new_run() {
    let previous = tail(0, 48_000, 48_000);
    assert!(!render_run_continues(Some(previous), 48_000 * 30, 48_000.0));
}

/// **回归：播放升起就是"这次渲染结束了"。**
///
/// 【为什么这条必须钉住】续算的判据只看位置；而"用户开始播放"与"渲染的下一段"
/// 在位置上可能完全连续。播放是显式信号，必须由它来断开，不能等位置对不上。
#[test]
fn a_real_play_ends_the_run() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    feed_chunk(&pass, &sequence, 0, 0);
    let run = pass.run_id();
    // 下一块带着 kPlaying=1 到达：这是真实传输，不是渲染的下一段。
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

/// **回归：无法解释的位置跳变结束 run。**
#[test]
fn an_unexplained_jump_ends_the_run() {
    let pass = ProcessingPass::default();
    let sequence = sequence();
    feed_chunk(&pass, &sequence, 0, 0);
    let run = pass.run_id();
    pass.end();
    // 跳了 5 s，而上一个 pass 只消费了 40 000 帧：这不是"下一段"。
    feed_chunk(&pass, &sequence, 48_000 * 5, 1);
    assert!(!pass.continues_render_run());
    assert_ne!(pass.run_id(), run);
}

/// **回归：同一段渲染两次不得并成一个 run。**
///
/// 【为什么会被并上】第二次渲染的首块位置与第一次的最后一块完全相同（同一段起止），
/// "位置被钉住"这一支会判成续算，新文件于是从中间开始。用户停手时 `end_run` 会丢掉
/// 尾巴；这条把那个动作钉住。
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

/// **回归："play" 的 `run end` 行必须延迟到非实时线程打。**
///
/// 【为什么钉】"play" 这一种结束发生在宿主音频线程上（起播打断冻结预览）。旧行为
/// 在那里 format! + log::info! —— 堆分配加日志管线锁，正是 RT 纪律禁止的事。现在
/// 音频线程只把读数存进待发槽位；行由 `take_pending_end_log` 的读者（调用点或会话
/// actor 心跳）补打，且一条只能被取走一次。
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

/// 非预览 pass 的 `end_run` 不产生待发行：与旧行为一致（那时也不打日志）。
#[test]
fn a_non_preview_end_run_leaves_no_pending_line() {
    let pass = ProcessingPass::default();
    pass.end_run("stop");
    assert!(pass.take_pending_end_log().is_none());
}

/// **兜底：pass 数超过上界就开新 run。**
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

/// **两档静默阈值**：没有 run 在跑时 2 s 收尾；run 还开着（chunk 之间）等 30 s。
#[test]
fn a_quiet_preview_only_waits_long_when_a_run_is_open() {
    assert_eq!(preview_idle_limit(false), PREVIEW_QUIET_MS);
    assert_eq!(preview_idle_limit(true), RENDER_RUN_IDLE_MS);
    // 现场最长的 chunk 间隔是 16.6 s，阈值必须高于它。（常量比较，编译期断言即可。）
    const { assert!(RENDER_RUN_IDLE_MS > 16_600) };
}
