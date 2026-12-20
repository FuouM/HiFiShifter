use super::*;

/// 一个"位置钉住、音频在流动"的宿主上下文（VEGAS 起播窗口的形状）。
fn pinned_context(position: i64) -> crate::audio_abi::ProcessContext {
    crate::audio_abi::ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_PLAYING,
        sample_rate: 48_000.0,
        project_time_samples: position,
        ..Default::default()
    }
}

/// **位置钉住但音频在流动 ⇒ 位置由本插件按块长推进。**
///
/// 【为什么这是问题一/二的回归】VEGAS 起播窗口里 `projectTimeSamples` 不动，而输入
/// 已经在按块长流动。判据若只看位置，这些块会被判成 `Resting`：捕获拒绝写入、输出
/// 被清空。这条钉住"内容变化 ⇒ 位置前进"。
#[test]
fn a_pinned_start_with_live_audio_advances_the_position() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    let mut seen = Vec::new();
    for index in 0..5_u64 {
        // 每块内容不同 ⇒ 音频在流动。
        owner.streams[stream.index()].note_activity(0x1000 + index);
        let block = owner.note_stream_block(stream, &context, 256, index == 0, false);
        seen.push((block.position, block.phase));
    }
    assert_eq!(seen[0].0, 1_000, "首块落在宿主报的位置上");
    assert_eq!(seen[1].0, 1_256, "第二块必须前进一个块长");
    assert_eq!(seen[2].0, 1_512);
    assert_eq!(seen[3].0, 1_768);
    assert_eq!(seen[4].0, 2_024);
    assert_eq!(
        PositionSource::from_code(
            owner.streams[stream.index()]
                .last_source
                .load(Ordering::Acquire)
        ),
        Some(PositionSource::Project),
        "计数器推进时标签仍是 Project：宿主给的那个起点确实是 Project"
    );
    for (position, phase) in &seen[1..] {
        assert_eq!(
            *phase,
            TransportPhase::Rolling,
            "位置 {position} 必须被当成在走，否则捕获与输出都会被拒绝"
        );
    }
    assert_eq!(
        owner.streams[stream.index()]
            .counted_blocks
            .load(Ordering::Acquire),
        4,
        "起播那一块的位置来自宿主（R1），之后 4 块由计数器推进"
    );
}

/// **停播时同一份内容反复到达仍然判 `Resting`。**
///
/// 【为什么这条必须同时存在】放宽"位置不动 ⇒ 停播"的方向正好是"停播时不得出声"。
/// 若只按"有信号"判流动，FL Studio 停播时会把同一段非零内容判成播放，用户又会听到
/// 反复播放的一小段。判据必须是"内容**在变**"。
#[test]
fn a_pinned_silent_repeat_stays_resting() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    for index in 0..20_u64 {
        // 同一份内容、**没有**播放上升沿 ⇒ 这是停播重复，不是起播窗口。
        owner.streams[stream.index()].note_activity(0x2000);
        let block = owner.note_stream_block(stream, &context, 256, false, false);
        if index > 0 {
            assert_eq!(
                block.phase,
                TransportPhase::Resting,
                "第 {index} 块的同一份内容不得被判成在走"
            );
            assert_eq!(block.position, 1_000, "位置必须保持钉住");
        }
    }
    assert_eq!(
        owner.streams[stream.index()]
            .counted_blocks
            .load(Ordering::Acquire),
        0,
        "停播重复投递一块都不许推进"
    );
}

/// **停播时的静音首块不得伪造起播窗口（REAPER CLAP 现场）。**
///
/// 【为什么钉这条】`capture_start` 会重置流几何，`had` 归零；REAPER 停播时仍持续
/// process 固定光标处的静音块。旧实现把「首块 + kPlaying=0」无条件当成 VEGAS 起播
/// 容差，打开 1 秒有界窗口 ⇒ 静音被逐块记成 take，界面上「没播放却在计时、到 1s
/// 自动停」。判据现在要求本块真的有信号：纯静音块没有任何证据能证明宿主在起播。
#[test]
fn a_silent_stopped_first_block_never_opens_the_start_window() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let raw = 381_648_i64;
    // 首块：宿主没播、输入全静音。
    owner.streams[stream.index()].note_block_silence(true);
    let first = owner.note_stream_geometry(
        stream,
        raw,
        512,
        48_000.0,
        StreamTime::default(),
        false,
        false,
        false,
    );
    assert!(!first.transport_active, "停播静音首块无权推进位置/写捕获");
    assert!(!first.start_window, "停播静音首块不得打开起点窗口");
    // 宿主持续送同样的停播静音块（远超旧实现那 1 秒窗口）：一个都不许被记账。
    for _ in 0..100 {
        owner.streams[stream.index()].note_block_silence(true);
        let block = owner.note_stream_geometry(
            stream,
            raw,
            512,
            48_000.0,
            StreamTime::default(),
            false,
            false,
            false,
        );
        assert!(!block.transport_active);
    }
    assert_eq!(
        owner.streams[stream.index()]
            .counted_blocks
            .load(Ordering::Acquire),
        0,
        "宿主没播放 ⇒ 一帧都不许计入捕获"
    );
    // 一旦宿主真的起播（kPlaying 升起 + 有信号），同一个 owner 必须立刻放行。
    owner.streams[stream.index()].note_block_silence(false);
    let live = owner.note_stream_geometry(
        stream,
        raw,
        512,
        48_000.0,
        StreamTime::default(),
        true,
        false,
        true,
    );
    assert!(live.transport_active, "真实起播必须立刻有权推进");
}

/// **起播窗口里的静音/持续音也必须按块长推进。**
///
/// 【为什么这是问题一的回归】VEGAS 在钉住窗口里可能先送 0.4 s 静音，再送内容。
/// 只按"内容变化"判流动会把这 0.4 s 当成停播；resync 时整段缺失，时间线在 0.66 s
/// 处被切成两个 clip。上升沿给出的一次性窗口必须覆盖它。
#[test]
fn a_pinned_silent_start_advances_the_position() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    let mut seen = Vec::new();
    for index in 0..40_u64 {
        // 同一份内容、且是全零：没有"内容变化"证据，但上升沿锁存必须推进。
        owner.streams[stream.index()].note_activity(0x6000);
        owner.streams[stream.index()].note_block_silence(true);
        let block = owner.note_stream_block(stream, &context, 256, index == 0, false);
        seen.push(block.position);
    }
    assert_eq!(seen[0], 1_000, "首块落在宿主报的位置上");
    assert_eq!(
        seen[39],
        1_000 + 39 * 256,
        "上升沿之后 1 秒内的静音块必须按块长推进"
    );
    assert!(
        owner.streams[stream.index()]
            .counted_blocks
            .load(Ordering::Acquire)
            > 0,
        "必须记录计数器推进的块数"
    );
    assert_eq!(
        PositionSource::from_code(
            owner.streams[stream.index()]
                .last_source
                .load(Ordering::Acquire)
        ),
        Some(PositionSource::Project),
        "计数器推进时标签仍是 Project（位置由谁给与来自哪条时钟是两件事）"
    );
}

/// **起播窗口里"前段静音 + 后段内容"整段都要按块长推进。**
///
/// 【为什么这是问题一 1a 的回归】VEGAS 的窗口约 0.66 s：前 0.4 s 静音、后 0.26 s 内容。
/// 旧的逐块锁存只保护静音块；内容一变化，`was_stationary` 清零与
/// `CARRIED_STALL_BLOCKS` 撤销立刻重新生效，把已记账的 0.4 s 抹掉 ——
/// 用户听到的就是"0.4 s 处咔"与"0.66 s 断成两个 clip"。区间锁存必须让两段连起来。
#[test]
fn a_window_spanning_silence_and_live_audio_advances_the_whole_window() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    let mut seen = Vec::new();
    // 20 块静音（0.4 s @ 256/48k 约 20 块）+ 20 块内容 = 40 块 / 10240 帧 ≈ 0.21 s。
    // 小于 1 s 窗口，所以 40 块全在窗口内；这条钉的是"静音段与内容段连起来"。
    for index in 0..40_u64 {
        if index < 20 {
            // 前 20 块静音：内容指纹相同、且标记为静音。
            owner.streams[stream.index()].note_activity(0x7000);
            owner.streams[stream.index()].note_block_silence(true);
        } else {
            // 后 20 块内容在变。
            owner.streams[stream.index()].note_activity(0x7000 + index);
            owner.streams[stream.index()].note_block_silence(false);
        }
        let block = owner.note_stream_block(stream, &context, 256, index == 0, false);
        seen.push(block.position);
    }
    for (index, position) in seen.iter().enumerate() {
        assert_eq!(
            *position,
            1_000 + index as i64 * 256,
            "第 {index} 块必须落在记账位置上（窗口是区间，不因内容从静音转为有声而中断）"
        );
    }
    let geometry = &owner.streams[stream.index()];
    assert_eq!(
        geometry.pass.load(Ordering::Acquire),
        1,
        "一次起播只开一个 pass"
    );
    assert!(
        geometry.counted_run.load(Ordering::Acquire) <= (48_000.0 * PRE_ROLL_CAP_SEC) as u64,
        "40 块还在 1 s 窗口内：窗口仍然开着"
    );
    assert_eq!(
        geometry.counted_frames.load(Ordering::Acquire),
        39 * 256,
        "窗口内由计数器推进的帧数必须覆盖整个窗口（首块由宿主给位置）"
    );
    assert_eq!(
        geometry.counted_blocks.load(Ordering::Acquire),
        39,
        "首块的位置来自宿主，其余 39 块按块长记账：静音段与内容段都不能被抹掉"
    );
}

/// **T12：第一块是静音时，它的帧数也必须计入前导静音。**
///
/// 【为什么这是问题一的回归】VEGAS 的窗口从**第一块**开始就钉住位置。旧判据
/// `had && raw_start == last_raw` 在第一块上恒假（`had == false`），于是第一块的
/// 静音一次都没被累积 —— 窗口前段的静音要么全丢、要么要多两块才立起来，
/// 表现为"0.4 s 附近浮动"的一次源切换。
#[test]
fn the_first_silent_block_accumulates_the_lead_in() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    owner.streams[stream.index()].note_activity(0x9000);
    owner.streams[stream.index()].note_block_silence(true);
    let first = owner.note_stream_block(stream, &context, 256, true, false);
    assert_eq!(first.preceding_silent_frames, 0, "本块之前没有任何静音");

    // 第二块仍静音：它读到的 `preceding_silent_frames` 必须包含第一块的 256 帧。
    owner.streams[stream.index()].note_activity(0x9000);
    owner.streams[stream.index()].note_block_silence(true);
    let second = owner.note_stream_block(stream, &context, 256, false, false);
    assert_eq!(
        second.preceding_silent_frames, 256,
        "第一块（had == false）的静音必须被累积"
    );
}

/// **T12：没有输入平面（宿主标了 silence_flags）与全零平面在沉默判据上是同一件事。**
///
/// 【为什么必须钉住】`note_block_silence` 旧入参要求 `block.has_audio()`，于是
/// "宿主标了静音"被当成"没有证据" —— 整段起播窗口的静音一次都记不下来。
#[test]
fn a_block_without_audio_planes_counts_as_silent() {
    let block = hifishifter_capture::recorder::InputBlock {
        start: 0,
        frames: 8,
        sample_rate: 48_000.0,
        planes: [None, None],
        playing: true,
    };
    assert!(block_is_silent(&block), "空平面必须被判成静音");
    let zeros: &'static [f32] = Box::leak(vec![0.0_f32; 8].into_boxed_slice());
    let block = hifishifter_capture::recorder::InputBlock {
        start: 0,
        frames: 8,
        sample_rate: 48_000.0,
        planes: [Some(zeros), Some(zeros)],
        playing: true,
    };
    assert!(block_is_silent(&block), "全零平面同样判成静音");
}

/// **窗口一旦见到"逐块完全相同的非零内容"就立刻作废。**
///
/// 【为什么这条与上一条并存】FL Studio 停播时 `kPlaying` 仍为 1、内容逐块相同。
/// 若窗口不看内容就把同一段重复判成播放，停播光标会继续出声。这也是唯一能与
/// VEGAS 起播窗口区分的证据：VEGAS 送的是静音，FL 送的是同一份非零内容。
#[test]
fn a_repeated_nonzero_block_closes_the_window_immediately() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    let mut positions = Vec::new();
    for index in 0..20_u64 {
        // 同一份非零内容：`unchanged_run` 会累加，`last_block_silent` 为 false。
        owner.streams[stream.index()].note_activity(0x8000);
        owner.streams[stream.index()].note_block_silence(false);
        let block = owner.note_stream_block(stream, &context, 256, index == 0, false);
        positions.push(block.position);
    }
    assert_eq!(positions[0], 1_000, "首块落在宿主报的位置上");
    for (index, position) in positions.iter().enumerate().skip(1) {
        assert_eq!(
            *position, 1_000,
            "第 {index} 块的位置必须保持钉住：重复内容当场收口窗口"
        );
    }
    let geometry = &owner.streams[stream.index()];
    assert_eq!(
        geometry.counted_run.load(Ordering::Acquire),
        0,
        "窗口必须因重复内容而当场作废（计数器一帧都没记过）"
    );
    assert_eq!(
        geometry.counted_blocks.load(Ordering::Acquire),
        0,
        "起播那一块的位置来自宿主，重复内容一块都不许推进 —— 计数器一次都不该动"
    );
}

/// **从停播转入播放时，停播期间累积的帧数必须清零。**
///
/// 【为什么必须有这一条】宿主可以一直报 `kPlaying` 却钉住位置（停播）。那些重复块
/// 会累积"已送来的帧数"。若不清零，用户一按播放，第一块就会落到停播时长的后面 ——
/// 音频与工程位置整体错位。
#[test]
fn a_stationary_stretch_does_not_offset_the_real_start() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    // 先停 40 块（同一份内容）—— 这一段**没有**播放上升沿，它只是停播重复。
    for _ in 0..40_u64 {
        owner.streams[stream.index()].note_activity(0x3000);
        owner.note_stream_block(stream, &context, 256, false, false);
    }
    let mut seen = Vec::new();
    for index in 0..3_u64 {
        owner.streams[stream.index()].note_activity(0x4000 + index);
        // 真正的起播上升沿在第一块流动块上。
        let block = owner.note_stream_block(stream, &context, 256, index == 0, false);
        seen.push(block.position);
    }
    assert_eq!(
        seen,
        vec![1_000, 1_256, 1_512],
        "真实起播必须从宿主报的位置开始，不能被停播期间的重复块推后"
    );
}
