use super::*;

/// A host context with a pinned position and flowing audio (the shape of the VEGAS start window).
fn pinned_context(position: i64) -> crate::audio_abi::ProcessContext {
    crate::audio_abi::ProcessContext {
        state: crate::audio_abi::PROCESS_CONTEXT_PLAYING,
        sample_rate: 48_000.0,
        project_time_samples: position,
        ..Default::default()
    }
}

/// Pinned position but flowing audio: the plug-in advances the position by block length (content
/// changes mean the position advances; a position-only criterion would judge `Resting`).
#[test]
fn a_pinned_start_with_live_audio_advances_the_position() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    let mut seen = Vec::new();
    for index in 0..5_u64 {
        // Different content each block: the audio is flowing.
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

/// The same content arriving repeatedly while stopped is still `Resting` (FL Studio repeats it).
#[test]
fn a_pinned_silent_repeat_stays_resting() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    for index in 0..20_u64 {
        // The same content with no play rising edge: stopped repetition, not a start window.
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

/// A silent first block while stopped must not fake a start window (REAPER CLAP): the criterion
/// requires real signal in the block.
#[test]
fn a_silent_stopped_first_block_never_opens_the_start_window() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let raw = 381_648_i64;
    // First block: the host is not playing and the input is all silent.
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
    // The host keeps sending the same silent stopped blocks (far beyond the old 1 s window): none
    // may be booked.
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
    // Once the host really starts (kPlaying rises + signal), the same owner must let it through.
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

/// Silence / sustained tones inside the start window also advance by block length (VEGAS may send
/// 0.4 s of silence first).
#[test]
fn a_pinned_silent_start_advances_the_position() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    let mut seen = Vec::new();
    for index in 0..40_u64 {
        // The same all-zero content: no "content change" evidence, but the rising-edge latch must
        // advance.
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

/// "Silence first + content later" inside the start window advances by block length throughout (the
/// range latch must connect both parts; problem 1a).
#[test]
fn a_window_spanning_silence_and_live_audio_advances_the_whole_window() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    let mut seen = Vec::new();
    // 20 silent blocks + 20 content blocks = 40 blocks / 10240 frames, about 0.21 s: below the 1 s
    // window, so all 40 are inside it; this pins "the silent and content parts connect".
    for index in 0..40_u64 {
        if index < 20 {
            // First 20 blocks silent: identical content fingerprint, marked silent.
            owner.streams[stream.index()].note_activity(0x7000);
            owner.streams[stream.index()].note_block_silence(true);
        } else {
            // The last 20 blocks have changing content.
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

/// T12: a silent first block's frames must count toward the leading silence (the old criterion
/// `had && raw_start == last_raw` is always false on the first block).
#[test]
fn the_first_silent_block_accumulates_the_lead_in() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    owner.streams[stream.index()].note_activity(0x9000);
    owner.streams[stream.index()].note_block_silence(true);
    let first = owner.note_stream_block(stream, &context, 256, true, false);
    assert_eq!(first.preceding_silent_frames, 0, "本块之前没有任何静音");

    // The second block is still silent: its `preceding_silent_frames` must include the first
    // block's 256 frames.
    owner.streams[stream.index()].note_activity(0x9000);
    owner.streams[stream.index()].note_block_silence(true);
    let second = owner.note_stream_block(stream, &context, 256, false, false);
    assert_eq!(
        second.preceding_silent_frames, 256,
        "第一块（had == false）的静音必须被累积"
    );
}

/// T12: no input plane (host set silence_flags) and an all-zero plane are the same evidence.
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

/// The window is voided once block-identical non-zero content appears (FL Studio stopped; VEGAS
/// sends silence in its start window instead).
#[test]
fn a_repeated_nonzero_block_closes_the_window_immediately() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    let mut positions = Vec::new();
    for index in 0..20_u64 {
        // The same non-zero content: `unchanged_run` accumulates, `last_block_silent` is false.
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

/// When going from stopped to playing, the frames accumulated while stopped must be reset (else the
/// first block lands after the stopped duration).
#[test]
fn a_stationary_stretch_does_not_offset_the_real_start() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let context = pinned_context(1_000);
    // Stop for 40 blocks first (the same content): no play rising edge, only stopped repetition.
    for _ in 0..40_u64 {
        owner.streams[stream.index()].note_activity(0x3000);
        owner.note_stream_block(stream, &context, 256, false, false);
    }
    let mut seen = Vec::new();
    for index in 0..3_u64 {
        owner.streams[stream.index()].note_activity(0x4000 + index);
        // The real start rising edge is on the first flowing block.
        let block = owner.note_stream_block(stream, &context, 256, index == 0, false);
        seen.push(block.position);
    }
    assert_eq!(
        seen,
        vec![1_000, 1_256, 1_512],
        "真实起播必须从宿主报的位置开始，不能被停播期间的重复块推后"
    );
}
