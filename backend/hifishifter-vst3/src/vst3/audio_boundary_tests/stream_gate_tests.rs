//! 实时流门控、prefetch 与审计边界测试（从 `audio_boundary_tests` 纯搬出）。

use super::*;

/// 通过真实 `process` 入口跑一块，返回输出左右平面。
fn run_stream_block(
    processor: &mut Processor,
    mode: i32,
    state: u32,
    start: i64,
    frames: usize,
    value: f32,
) -> (Vec<f32>, Vec<f32>) {
    let mut input_left = vec![value; frames];
    let mut input_right = vec![value; frames];
    let mut input_planes = [input_left.as_mut_ptr(), input_right.as_mut_ptr()];
    let mut input = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: input_planes.as_mut_ptr(),
    };
    let mut output_left = vec![0.0_f32; frames];
    let mut output_right = vec![0.0_f32; frames];
    let mut output_planes = [output_left.as_mut_ptr(), output_right.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 3,
        channel_buffers: output_planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state,
        sample_rate: 48_000.0,
        project_time_samples: start,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: mode,
        num_samples: frames as i32,
        num_inputs: 1,
        num_outputs: 1,
        inputs: &raw mut input,
        outputs: &raw mut output,
        process_context: &raw mut context,
        ..Default::default()
    };
    let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(processor), (&raw mut data).cast()) };
    assert_eq!(result, K_RESULT_OK);
    (output_left, output_right)
}

/// **prefetch 块（`kPlaying == 0`）的输出不得被实时传输状态清空。**
///
/// 【为什么这是“开头 0.7 s 空洞”的回归】ASIO Guard 会在起播前预取；这批输出
/// 稍后才被播放。此刻的 `kPlaying` 与内容正确性无关。
#[test]
fn a_prefetch_block_without_playing_still_outputs_audio() {
    let mut processor = Processor::create().unwrap();
    processor
        .extension_owner
        .note_binding_window_closed_without_ara();
    for _ in 0..2 {
        let (left, right) = run_stream_block(&mut processor, 1, 0, 0, 8, 0.5);
        assert_eq!(left, vec![0.5; 8], "prefetch 输出不得被清空");
        assert_eq!(right, vec![0.5; 8]);
    }
    let diagnostics = processor.extension_owner.block_diagnostics_json(0);
    assert_eq!(
        diagnostics["streams"]["prefetch"]["gate_cleared"], 0,
        "prefetch 的清零必须是 0"
    );
}

/// 门控清零的新语义：块内不得重新输出重复内容，只允许上一块尾巴的淡出。
///
/// 【为什么不再断言"全零"】去咔要求门控**淡到零**而不是阶跃到零；短块（< 1.3 ms）
/// 会整块都是这段淡出。判据因此是"单调衰减且块尾归零"，而不是"每个样本都是零"。
fn assert_gate_faded_out(block: &[f32], what: &str) {
    assert_eq!(
        block.last().copied(),
        Some(0.0),
        "{what}：块尾必须精确归零（实测 {block:?}）"
    );
    assert!(
        block.windows(2).all(|pair| pair[0] >= pair[1]),
        "{what}：只允许单调淡出，不得重新输出重复内容（实测 {block:?}）"
    );
}

/// **同一实时区间重复投递：第一次出音，之后静音。**
///
/// 【为什么不能靠“首块保守静音”】那会把真正起播的第一块吞掉；区间去重才能
/// 同时满足“第一次必须能听到”和“停播光标不嗡嗡响”。
#[test]
fn a_repeated_realtime_block_is_silenced_after_the_first_occurrence() {
    let mut processor = Processor::create().unwrap();
    processor
        .extension_owner
        .note_binding_window_closed_without_ara();
    let (first, _) = run_stream_block(&mut processor, 0, 0, 0, 8, 0.5);
    assert_eq!(first, vec![0.5; 8], "首次出现的区间必须出音");
    // 【T20：单块抖动不静音】门控要求**连续两块**都不推进才淡出。播放中途的
    // 一次调度抖动 / 一次区间复用只命中单块，若逐块静音，用户听到的是一次
    // 1.3 ms 的掉零 —— 那正是"播放过程中随机地咔"。
    let (second, _) = run_stream_block(&mut processor, 0, 0, 0, 8, 0.5);
    assert_eq!(second, vec![0.5; 8], "单块重复仍要出声（抖动不该变成咔）");
    let (third, _) = run_stream_block(&mut processor, 0, 0, 0, 8, 0.5);
    assert_gate_faded_out(&third, "连续不推进才允许静音");
    let diagnostics = processor.extension_owner.block_diagnostics_json(0);
    assert_eq!(diagnostics["streams"]["realtime"]["gate_cleared"], 1);
}

/// **FL Studio 形态：停播仍置 `kPlaying = 1`，同一块反复到达也不能反复出音。**
///
/// 【为什么这条是问题四的回归】旧门控只在 `kPlaying == 0` 时才清输出；只要宿主
/// 一直置 1，位置钉住的块就会每块都把同一段快照重写一遍。
#[test]
fn a_pinned_block_with_playing_one_is_silenced_after_the_first_occurrence() {
    let mut processor = Processor::create().unwrap();
    processor
        .extension_owner
        .note_binding_window_closed_without_ara();
    let playing = hifishifter_plugin::audio_abi::PROCESS_CONTEXT_PLAYING;
    let (first, _) = run_stream_block(&mut processor, 0, playing, 0, 8, 0.5);
    assert_eq!(first, vec![0.5; 8], "首次出现的区间必须出音");
    // 【T20】同上去抖：连续两块不推进才静音。
    let (second, _) = run_stream_block(&mut processor, 0, playing, 0, 8, 0.5);
    assert_eq!(second, vec![0.5; 8], "单块重复仍要出声");
    let (third, _) = run_stream_block(&mut processor, 0, playing, 0, 8, 0.5);
    assert_gate_faded_out(&third, "kPlaying 常置 1 不能把同一位置的重复块变成连续输出");
    let diagnostics = processor.extension_owner.block_diagnostics_json(0);
    assert_eq!(diagnostics["streams"]["realtime"]["gate_cleared"], 1);
}

/// **prefetch/实时交错时，捕获只跟随被选举的那条流，开头窗口完整。**
#[test]
fn interleaved_prefetch_and_realtime_capture_the_whole_first_window() {
    let mut processor = Processor::create().unwrap();
    processor
        .extension_owner
        .note_binding_window_closed_without_ara();
    processor.extension_owner.set_setup_sample_rate(48_000.0);
    processor.extension_owner.capture().start().unwrap();
    let frames = 1024_usize;
    for (mode, start, length) in [
        (1_i32, 0_i64, frames),
        (0, 0, 64),
        (1, frames as i64, frames),
        (0, 64, 64),
    ] {
        let _ = run_stream_block(&mut processor, mode, 0, start, length, 0.5);
    }
    let take = processor.extension_owner.capture().stop().unwrap();
    assert_eq!(take, 1);
    let diagnostics = processor
        .extension_owner
        .capture()
        .capture_diagnostics()
        .unwrap();
    assert_eq!(
        diagnostics.elected,
        Some(hifishifter_capture::recorder::ProcessStream::Prefetch),
        "prefetch-only 的起播窗口必须由 prefetch 供料"
    );
    assert_eq!(diagnostics.stream_switches, 0);
    let (timeline, _, _) = processor.extension_owner.capture().render_input().unwrap();
    assert_eq!(timeline.clips.len(), 1);
    let clip = &timeline.clips[0];
    assert_eq!(clip.start_sec, 0.0);
    let expected = (2 * frames) as f64 / 48_000.0;
    assert!(
        (clip.length_sec - expected).abs() < 1e-9,
        "两块 prefetch 都必须进 take（实际 {}，期望 {expected}）",
        clip.length_sec
    );
}

/// **VEGAS 形状：1 帧、in-place、直通 + 高详细度审计，输出必须保持有限。**
///
/// 【为什么这是 +inf dB 的边界回归】现场日志里 VEGAS 的首块是 1 帧直通
/// （kind=6），`[buf] audit` 报 `unwritten=2`。根因不是漏写，而是审计先把
/// 与输入共享的输出平面写成 NaN，直通分支在 `source == target` 时跳过了复制 ——
/// 宿主电平计于是把 NaN 显示成 +inf dB。本用例把那条链路原样摆出来：同一个
/// `AudioBusBuffers` 同时当输入与输出，审计打开，样本必须逐位不变且有限。
#[test]
fn in_place_passthrough_is_not_poisoned_by_high_verbosity_audit() {
    let mut processor = Processor::create().unwrap();
    let mut left = [0.25_f32];
    let mut right = [-0.5_f32];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: hifishifter_plugin::audio_abi::PROCESS_CONTEXT_PLAYING,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: 1,
        num_inputs: 1,
        num_outputs: 1,
        inputs: &raw mut bus,
        outputs: &raw mut bus,
        process_context: &raw mut context,
        ..Default::default()
    };
    // 审计只在本线程打开：并行用例不会因此被点亮。
    let _audit = hifishifter_plugin::audio_stats::test_support::enable_buffer_audit();
    let result =
        unsafe { (AUDIO_VTBL.process)(audio_ptr(&mut *processor), (&raw mut data).cast()) };
    assert_eq!(result, K_RESULT_OK);
    assert_eq!(left, [0.25], "直通输出必须逐位等于输入");
    assert_eq!(right, [-0.5]);
    assert!(
        left[0].is_finite() && right[0].is_finite(),
        "审计绝不能把宿主输入毒化成 NaN（电平计会显示 +inf dB）"
    );
}
