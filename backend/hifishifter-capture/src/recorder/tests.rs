use super::*;

/// 造一个长度为 `frames` 的备用缓冲。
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

/// 造一个只含一条声道的块，样本值等于帧号。
fn block(start: i64, frames: usize, rate: f64) -> (Vec<f32>, InputBlock<'static>) {
    // 泄漏一份样本缓冲，让 `InputBlock` 的借用满足 'static（测试专用）。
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

/// 同一个块，但宿主**没在播放**（停播后仍会 process 的那种）。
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

/// 时间基切换必须平移**整条 take**，而不是只平移 active。
#[test]
fn rebase_take_moves_already_sealed_segments_too() {
    let mut capture = started(8, 2);
    for start in [31_000, 31_004] {
        let (_, view) = block(start, 4, 48_000.0);
        capture.on_block(view);
    }
    // 8 帧容量 ⇒ 第一段已封口；再来一块进入第二段。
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

/// **域切换必须同时平移 lookbehind pending，并清掉它的去重键。**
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

/// **新传输 epoch 必须作废上一遍的 pending。**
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

/// 停播块内容在变、甚至静音，也不得推进位置或写素材。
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

/// 连续块必须写进**同一个**段，且样本落在正确的段内偏移上。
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
    // 第 0 块的样本值 = 帧号/1024，因此段内偏移 i 的值就是 i/1024。
    assert!((segment.planes[0][5] - 1.0 / 1024.0).abs() < 1e-9);
    assert_eq!(segment.loss, SegmentLoss::First);
}

/// **跳跃必须切段**：一个段里不能含两段不相邻的工程时间。
///
/// 【为什么这是核心不变量】段的定义就是"物理连续"。若跳跃不切段，段的
/// `origin + 偏移` 与真实工程位置就对不上，整条时间轴会静默错位。
#[test]
fn a_position_jump_starts_a_new_segment_and_records_the_gap() {
    let mut capture = started(16, 2);
    let (_, first) = block(0, 4, 48_000.0);
    assert_eq!(capture.on_block(first), CaptureOutcome::Captured);
    // 跳到工程位置 100：中间 96 帧没有被录到。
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

/// 段满自动封口，下一块落到新段上（备用缓冲被消费）。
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

/// 备用缓冲用尽时**停止捕获**，而不是阻塞或分配。
#[test]
fn running_out_of_spares_stops_capture_instead_of_blocking() {
    let mut capture = started(8, 1);
    // 第一段用掉唯一的备用；第二段无处可去。
    for start in [0, 4, 8, 12] {
        let (_, view) = block(start, 4, 48_000.0);
        capture.on_block(view);
    }
    assert!(capture.is_stopped());
    assert_eq!(capture.stopped_reason(), Some(ClosedReason::NoSpare));
}

/// 位置倒退（循环回卷）**另起一段**，覆盖关系交给时间线视图按"后来者胜出"解决。
///
/// 【为什么不是丢弃】循环录制是本功能的主要用法：用户让宿主循环播放，唱一遍、
/// 再唱一遍。丢掉第二圈等于把用户刚唱的那一遍扔了。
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

/// 采样率变化必须停止捕获：已录样本的"秒"与新块不再可比。
#[test]
fn a_sample_rate_change_stops_the_capture() {
    let mut capture = started(64, 2);
    let (_, first) = block(0, 4, 48_000.0);
    capture.on_block(first);
    let (_, changed) = block(4, 4, 44_100.0);
    assert_eq!(capture.on_block(changed), CaptureOutcome::RateChanged);
    assert_eq!(capture.stopped_reason(), Some(ClosedReason::RateChanged));
}

/// 没有可用输入时写**等长的零**，保持时间轴连续。
///
/// 【为什么不能跳过不写】跳过会留下上一次使用的残留（爆音），或让段长度与工程
/// 时间不符（后面所有内容错位）。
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

/// 非法位置/采样率的块被丢弃，不污染时间轴。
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

/// 峰值按声道分别跟踪。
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

/// 没有输入时写下的段**全为零**，且不含非有限值。
///
/// 【为什么这条仍然要钉住】投影层按素材带上的窗口判静音（`timeline::Tape::is_silent`），
/// 而那个判据读的就是这里写下的样本 —— 如果捕获在这里留下的是残留值而不是零，
/// "全静音的录制"就会在时间轴上变成一段噪声。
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

/// **待命期一个样本都不写**：宿主没播放时按下的录制不产生任何素材。
///
/// 【为什么这是本模块最重要的回归点】"素材位置由播放决定、不由按键决定"这条语义
/// 全靠它。待命期若写了东西，素材就会落在"按录制时宿主恰好停在哪"这个与用户
/// 意图无关的位置上，而同一个动作（先按录制、再按播放）会因按键快慢得到两种结果。
#[test]
fn standby_writes_nothing_until_the_host_plays() {
    let mut capture = started(64, 2);
    // 宿主没播放：反复送块也不该有任何素材。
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

/// **素材的第一帧是宿主起播的那一帧，不是按下录制时宿主停在哪。**
///
/// 【为什么这条钉的是"位置随播放走"】它是用户反馈"先点录制再播放录不到"的直接
/// 修复点：宿主从 20 秒处起播，素材就必须从 20 秒开始 —— 哪怕用户在宿主停在
/// 0 秒时就按下了录制。
#[test]
fn the_first_frame_follows_the_host_not_the_button() {
    let mut capture = started(64, 2);
    // 用户按下录制时宿主停在 0，并在那里反复 process。
    for start in [0, 0, 0] {
        let (_, view) = block(start, 4, 48_000.0);
        assert_eq!(capture.on_block(paused(view)), CaptureOutcome::NotPlaying);
    }
    assert!(!capture.is_started(), "宿主没播放就还是待命");
    // 用户按了播放，宿主从 20 帧处开始。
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

/// **停播不封口**：暂停只让素材停止增长，重新起播且位置相接时无缝续录。
///
/// 【为什么停播不能结束本次录制】用户会停下来听一遍、再接着录，那是同一次录制的
/// 继续。若停播就 promote，用户必须重新按一次录制 —— 而那一次会重新待命，
/// 于是"接着录"这个动作变得不可能。
#[test]
fn a_paused_transport_keeps_the_take_and_resumes_seamlessly() {
    let mut capture = started(64, 2);
    let (_, first) = block(0, 4, 48_000.0);
    capture.on_block(first);
    // 停播：宿主把位置钉在 4 处反复 process（REAPER 的行为）。
    for _ in 0..5 {
        let (_, stalled) = block(4, 4, 48_000.0);
        assert_eq!(
            capture.on_block(paused(stalled)),
            CaptureOutcome::NotPlaying
        );
    }
    assert!(!capture.is_stopped(), "停播不该结束这次捕获");
    // 重新起播，位置正好接上。
    let (_, resumed) = block(4, 4, 48_000.0);
    assert_eq!(capture.on_block(resumed), CaptureOutcome::Captured);
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "续录必须落在同一个段里");
    assert_eq!(sealed[0].span(), 0..8);
    assert_eq!(capture.backwards, 0, "暂停不该被记成一次位置倒退");
    assert_eq!(capture.gaps, 0, "暂停不该被记成一次跳跃");
}

/// 停播后从**别处**续录：位置不相接 ⇒ 按跳跃切段，而不是被当成连续。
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

/// **到达上限就真的停**，且原因可归因。
///
/// 【为什么必须真的停】上限的意义就是"不要超过它"。记一笔然后继续录等于没有上限，
/// 而用户会据此以为"10 分钟后自动停"是可信的 —— 一个不生效的上限比没有上限更糟。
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
    // 上限是**结束**原因：它必须让用户知道。
    assert!(ClosedReason::LimitReached.is_notable());
}

/// 上限预警在到达前 10 秒触发。
///
/// 【为什么要走真实采样率】采样率是"帧 ↔ 秒"换算的唯一依据，而捕获只接受
/// `8000..=384000`（`normalize_rate`）—— 用一个玩具率（如 1 Hz）写测试会让每一块
/// 都被判成"没有可用位置"，于是测的其实是别的东西。
#[test]
fn the_limit_warning_fires_ten_seconds_early() {
    let rate = 48_000.0;
    // 上限 20 秒 = 960000 帧；段容量够大，让 11 秒素材落在一个段里。
    let mut capture = Capture::default();
    capture.start(
        1,
        600_000,
        vec![spare(600_000, 1)],
        [None, None],
        960_000,
        1,
    );
    // 1 秒一块。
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
    // 已录 11 秒 ⇒ 还剩 9 秒 < 10 秒。
    assert!(capture.limit_warning(), "还剩 9 秒时必须预警");
    assert!(!capture.is_stopped(), "预警不是停止：还没到上限");
}

/// 不限时长（`max_frames == 0`）时永不预警、永不自停。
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
/// **宿主 pre-roll（负 `projectTimeSamples`）在写入前被夹掉。**
///
/// 【为什么这是数据正确性】负起点会被投影成负 clip；渲染侧只夹窗口、不平移
/// 源窗口，整段内容会前移一个 pre-roll。夹掉负部分、源偏移同步跳过，才是正确对齐。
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

/// **整块都在工程 0 之前：不写、也不推进到“录制中”。**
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

/// **`kPlaying` 滞后但位置连续推进：第一块由 lookbehind 补回。**
///
/// 【为什么这条是用户报障的回归】宿主在起播窗口里用 ASIO Guard / anticipative
/// FX 提前处理时，前几块可能 `playing == false`。只按播放位判断会把开头整段丢掉。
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

/// **`kPlaying` 在第二块才置位：第一块同样从 pending 补回。**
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

/// **停播时向前 seek 一块，再继续钉住：不能把它录成素材。**
#[test]
fn a_seek_block_while_stopped_is_discarded_by_the_lookbehind() {
    let mut capture = started(64, 2);
    let (_, seek) = block(100, 8, 48_000.0);
    assert_eq!(
        capture.on_block_with_flow(paused(seek), true),
        CaptureOutcome::NotPlaying
    );
    // 下一块换了位置（不是首尾相接）⇒ pending 被替换，丢弃旧的候选。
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

/// **跳播产生的多段必须逐段上报，而不是被并成一段。**
///
/// 用户按下录制 → 录 3 秒 → 把播放光标跳到 30 秒 → 再录 3 秒。并集是 0..33 秒
/// 连续一段，界面据此画出的带子会说"整段都录到了"，而中间 27 秒是空的。
#[test]
fn merge_runs_keeps_a_jump_as_two_islands() {
    assert_eq!(
        merge_runs([0..4, 4..8, 3000..3004], MAX_CAPTURE_RUNS),
        vec![0..8, 3000..3004],
    );
}

/// 相邻段必须合并：一次 40 秒录制是**一个**区间，不是五个。
#[test]
fn merge_runs_joins_touching_segments() {
    assert_eq!(
        merge_runs([0..4, 4..8, 8..12], MAX_CAPTURE_RUNS),
        vec![0..12]
    );
    // 重叠也要并（循环回卷会让后一段压住前一段的尾巴）。
    assert_eq!(merge_runs([0..10, 6..14], MAX_CAPTURE_RUNS), vec![0..14]);
}

/// 乱序输入必须先排序，否则"最小间隙"会选错、输出也不再升序。
#[test]
fn merge_runs_sorts_its_input() {
    assert_eq!(
        merge_runs([3000..3004, 0..4, 4..8], MAX_CAPTURE_RUNS),
        vec![0..8, 3000..3004],
    );
}

/// 零长度区间不算"录到了"（位置推进但没写样本时会出现）。
#[test]
fn merge_runs_drops_empty_ranges() {
    assert_eq!(merge_runs([5..5, 0..4], MAX_CAPTURE_RUNS), vec![0..4]);
    assert!(merge_runs([], MAX_CAPTURE_RUNS).is_empty());
}

/// 超过上限时合并**最小的间隙**：大段空洞必须留着，细缝可以牺牲。
#[test]
fn merge_runs_collapses_the_smallest_gaps_first() {
    // 三个 1 帧的段，间隙分别是 1 与 1000。
    let merged = merge_runs([0..1, 2..3, 1003..1004], 2);
    assert_eq!(merged, vec![0..3, 1003..1004], "应当先吃掉 1 帧那条缝");
    // 上限为 1 时只剩一个区间，覆盖全跨度。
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

/// **宿主只用 prefetch：捕获必须跟随它，而不是一直等实时流。**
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

/// **两条流交错：每块都另起一段的旧行为必须消失。**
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

/// **交接处的半重叠必须裁剪前缀，而不是另起一段。**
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

/// **同一区间的整块重复不是新素材。**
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

/// **`kRecording` 出现时立即从 prefetch 交接给实时流。**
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

/// **Resting 块即使带着 `kPlaying` 也不写。**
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

/// **上升沿用新内容覆盖停播时写过的同几何块，而不是把它当成重复丢掉。**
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

/// **回卷时裁掉上一段越过新起点的尾巴。**
#[test]
fn a_backward_wrap_trims_the_overhang_tail() {
    let mut capture = started(64, 2);
    for start in [100, 104] {
        let (_, view) = block(start, 4, 48_000.0);
        assert_eq!(capture.on_block(view), CaptureOutcome::Captured);
    }
    // 同一循环起点重新开始：上一段 [100,108) 的 [104,108) 是越界的尾巴。
    let (_, wrap) = block(100, 4, 48_000.0);
    assert_eq!(capture.on_block(wrap), CaptureOutcome::Captured);
    assert_eq!(capture.overhang_trimmed_frames, 4);
    assert_eq!(capture.captured_frames(), 8, "4 - 4 + 4 + 4");
    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 2);
    assert_eq!(sealed[0].span(), 100..104);
    assert_eq!(sealed[1].span(), 100..104);
}

/// **回卷块不能被"完全覆盖"判定吞掉。**
///
/// 【为什么这是问题三的一个直接成因】停播时宿主会重复投递同一区间（内容相同），
/// 那必须跳过；循环回卷时块首也会回到同一位置，但**音频仍在流动**。此前两者
/// 共用"完全落在已录区间内 ⇒ Repeated"，于是每一圈的首块都被丢掉，那一圈永远
/// 开不了头。
#[test]
fn a_wrap_block_with_live_audio_starts_a_new_pass() {
    let mut capture = started(16, 2);
    for start in [0, 4, 8] {
        let (_, view) = block(start, 4, 48_000.0);
        assert_eq!(capture.on_block(view), CaptureOutcome::Captured);
    }
    // 回卷：位置回到 0，音频仍在流动。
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

/// **每一圈的所有段都带着循环区域终点。**
///
/// 【为什么终点必须跟着段走】投影按 `(loop_start, loop_end)` 分组；只记起点
/// 会把用户改了循环长度后在同一位置录的两次误合成一个区域。容量切段时后续段
/// 继承同一份身份，所以每一段都要有终点。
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
    // 第二圈：回卷到同一区域起点。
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

/// 停播时同一区间的重复投递仍然必须跳过（与上一条互为反例）。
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

/// **没有 cycle 元数据时，回卷到已存在段的起点就是同一循环区域的证据。**
///
/// 【为什么只认"已存在段的起点"】那是唯一可核对的几何：我们知道那段音频从
/// 这里开始、到哪里结束。回到区间中部的任意位置是用户 seek，不能据此猜循环。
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

/// **回卷到新位置不是循环，不得凭空造出一个区域。**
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

/// **起播窗口结束时的小缺口不得清掉循环身份。**
///
/// 【为什么】位置被钉住期间由本插件按块长记账，恢复前进时可能留下一个块级的取整
/// 差。那不是"跳到了别处"，按它清掉 `loop_start` 会把同一圈拆成两个组。
#[test]
fn a_small_start_window_gap_keeps_the_loop_identity() {
    let mut capture = started(64, 2);
    let mut context = ctx(ProcessStream::Realtime, true, false, true);
    context.cycle_start = Some(0);
    context.new_pass = true;
    let (_, view) = block(0, 4, 48_000.0);
    capture.on_block_with_context(view, context);

    // 记账取整差：期望 4，实际 8 —— 只差一个块。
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

/// 真正的大跳跃（seek 到别处）仍然退出循环 pass。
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

/// **起播 resync 的小缺口用静音桥接，且不新开段。**
#[test]
fn a_resync_gap_is_bridged_into_one_segment() {
    let mut capture = started(64, 2);
    let (_, view) = block(0, 4, 48_000.0);
    capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true));

    // 宿主恢复后的位置比我们自己记账的终点晚 12 帧。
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

/// **起播 resync 的向后纠正裁掉多记的尾巴，并继续同一段。**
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

/// **真实 seek 不会被 resync 桥接吞掉。**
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

/// **起播窗口整段都没写下时，resync 兜底从窗口锚点桥出同一个段。**
///
/// 【为什么这是问题一 1b 的兜底回归】T1 让起播窗口内的块在记账域里连续，
/// 于是暂存/提交通常能把它们写下来。但仍有宿主形状会让 `expected_next` 停在
/// `None`（窗口内 `phase` 全程不是 `Rolling`、pending 被另一条流挤掉、或宿主
/// 在窗口内改块长）。那种场合旧行为直接 `SegmentLoss::First` 从宿主恢复后的
/// 位置起段 —— 窗口内容全丢，时间线在窗口结束处断开。
///
/// 兜底用 [`Capture::window_anchor`]（暂存过的最早记账位置）作锚：从锚点到
/// 宿主位置的一段是真实播放过的时间，用静音补出来，段才能从窗口起点开始。
#[test]
fn an_untracked_start_window_is_bridged_from_the_window_anchor() {
    let mut capture = started(64, 2);
    // 窗口里的块：`paused` ⇒ 无强证据；`phase == Start` ⇒ 无弱证据 ⇒ 只暂存。
    // 记下的锚点是 0。
    for start in [0, 4, 8] {
        let (_, view) = block(start, 4, 48_000.0);
        let mut context = ctx(ProcessStream::Realtime, false, false, false);
        context.phase = TransportPhase::Start;
        capture.on_block_with_context(paused(view), context);
    }
    assert_eq!(capture.window_anchor, Some(0), "暂存要记下最早记账位置");

    // 模拟"一次都没写下"：把已提交的写入回滚成 `expected_next == None`。
    // （真实宿主形状见上面的说明；这里直接构造那个状态来钉兜底行为。）
    capture.expected_next = None;
    capture.active = None;
    // 这些暂存来自推进相位（真实窗口里 `phase == Rolling`）；只有这种暂存
    // 才允许事后桥接，见 `window_rolled`。
    capture.window_rolled = true;

    // 宿主位置恢复到 16，`kPlaying` 置 1，并标记这是记账纠正。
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
/// **窗口整段没写下时，兜底不依赖宿主的 `resync` 证据。**
///
/// 【为什么这是问题一的主回归】`resync` 由**流级**位置回退算出：窗口里宿主把
/// 位置钉住、`continuous`/`music` 又都没给时，`last_source` 停在 `Project`，
/// `resync` 恒为假 —— 而"窗口整段没写"恰好就是这种形状。兜底此前被
/// `if resync` 整段挡住，于是它从未执行过。现在判据换成捕获自己的状态
/// （一段都没写过 + 暂存块确实处在推进相位）。
#[test]
fn an_untracked_start_window_bridges_without_a_resync_flag() {
    let mut capture = started(64, 2);
    // 构造"窗口整段没写下"的状态：暂存过三块（锚点 0），但 pending 全部因
    // 不连续被丢弃，`expected_next` 仍是 None。`window_rolled` 标记这些暂存
    // 来自推进相位（真实窗口里 `phase == Rolling` 是唯一能说这件事的证据）。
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

    // 宿主位置恢复到 16；本块**没有** `resync` 标记（last_source 仍是 Project）。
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

/// **停在光标处的暂存块不参与桥接。**
///
/// 【为什么必须与上一条并存】用户在宿主停在 0 时按下录制、随后从 20 起播：
/// 那三块"停在 0 的重复投递"没有推进相位，不是播放时间，绝不能补进素材。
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

/// **lookbehind 提交首块时，前导静音必须仍然落地。**
///
/// 【为什么这是 round 15 未闭合的主回归】round 15 只在 `write_block` 的
/// `first_segment` 分支消费前导，而该分支要求 `active.is_none()`；VEGAS 的
/// 正常形状是"首块暂存、第二块经 `commit_pending` 提成 active、才写"——
/// 那一刻 `active` 已存在，前导恒为 0。本用例驱动**弱证据**（`playing=false`）
/// 的真实形状，钉住"提交时消费"。
#[test]
fn a_pinned_silent_lead_in_survives_the_lookbehind_commit() {
    let mut capture = started(1024, 4);
    // 块 1：内容在 P+8，之前有 8 帧静音；宿主没有 kPlaying（弱证据）。
    let (_, view) = block(8, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, false, false, true);
    context.phase = TransportPhase::Rolling;
    context.preceding_silent_frames = 8;
    assert_eq!(
        capture.on_block_with_context(paused(view), context),
        CaptureOutcome::NotPlaying,
        "弱证据的第一块只暂存"
    );
    // 块 2 与块 1 首尾相接：lookbehind 提交块 1，再由块 2 继续写。
    let (_, view) = block(12, 4, 48_000.0);
    let mut context = ctx(ProcessStream::Realtime, false, false, true);
    context.phase = TransportPhase::Rolling;
    capture.on_block_with_context(paused(view), context);

    let sealed = capture.finish(ClosedReason::Stopped);
    assert_eq!(sealed.len(), 1, "lookbehind 提交不得把 take 切成两段");
    // 【T15：前导只**记录**，不前插】旧实现把 8 帧零插到段首、把 origin 前移 8，
    // 于是快照的覆盖范围扩大到播放起点之前，而那一段是纯零 —— 在覆盖权重 1.0
    // 下按满幅输出，把宿主原声整个盖掉，紧接着就是内容的第一帧（用户听到的
    // "静音 0.4 s → 咔"）。
    //
    // 现在段从**内容起点**开始（8..12），那段没录到的窗口由宿主原声照常播放；
    // `pre_roll_frames` 保留为诊断读数，回答"我们到底漏了多少帧"。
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

/// **停播很久之后的上升沿不得把停播静音当成前导。**
///
/// 【为什么必须有这条】T2 让上升沿不再清空已观察到的静音（起播窗口里上升沿
/// 可能落在静音块上）；但用户停在光标处时宿主也会反复投递静音，那段不是
/// 播放时间。`discard_pre_roll` 是这两者的分界。
#[test]
fn a_rising_edge_after_a_long_stop_discards_the_stopped_silence() {
    let mut capture = started(1024, 4);
    // 停播：位置钉在 20，反复送同一块静音，前导累积到 8 帧。
    for _ in 0..2 {
        let (_, view) = block(20, 4, 48_000.0);
        let mut context = ctx(ProcessStream::Realtime, false, false, false);
        context.phase = TransportPhase::Start;
        context.preceding_silent_frames = 8;
        capture.on_block_with_context(paused(view), context);
    }
    // 上升沿：前导必须被显式作废（上层把 preceding 置 0 并带上 discard 位）。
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

/// **起播窗口的静音前导只记录、不前插。**
///
/// 【为什么契约反过来了】round 15/16 的做法是把"本块之前连续静音的帧数"补成
/// 段首，理由是"让快照覆盖范围与播放起点一致"。但补进去的是**零**，而渲染侧在
/// 覆盖范围内按 1.0 权重输出 —— 于是那段零把宿主原声整个盖掉，随后是内容的第一
/// 帧。用户听到的正是"静音 0.4 s → 咔"，而且这段静音会随素材变化（取决于漏了
/// 多少内容）。
///
/// 现在：段从内容起点开始，没录到的那段由宿主原声照常播放；漏掉的帧数记进
/// `pre_roll_frames` 供诊断。这才是"不宣称我们没录到的覆盖"。
#[test]
fn a_pinned_silent_lead_in_is_recorded_but_not_prepended() {
    let mut capture = started(1024, 4);
    // 第一块内容在 P+8；它之前有 8 帧静音。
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

/// **钉住区间结束后的几帧差值按记账纠正，不另起一段。**
///
/// 【为什么不能只靠 `resync`】没有 `kPlaying` 上升沿的窗口里 `last_source`
/// 一直是 Project；宿主位置恢复后的取整差会被判成 `Gap`，把 take 切成两个 clip。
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

/// **T13：向后 resync 纠正必须在裁掉的边界前淡出。**
///
/// 【为什么这是问题一的回归】向后纠正只做 `truncate`，保留下来的最后一帧是满幅；
/// 紧随其后的新块从零淡入 —— 边界处是一次"满幅 → 零"的阶跃，被原样烤进快照，
/// 播放时如实还原成一声"咔"。向前纠正早就有 `fade_active_tail_out` 配对，
/// 向后纠正此前没有。
#[test]
fn a_backward_resync_fades_before_it_trims() {
    let mut capture = started(64, 2);
    let (_, view) = block(0, 8, 48_000.0);
    assert_eq!(
        capture.on_block_with_context(view, ctx(ProcessStream::Realtime, true, false, true)),
        CaptureOutcome::Captured
    );

    // 宿主位置比我们少记 4 帧：向后纠正到 4，并把 4..8 裁掉。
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
