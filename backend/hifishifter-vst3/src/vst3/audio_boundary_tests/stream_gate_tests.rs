//! Boundary tests of real-time stream gating, prefetch and the buffer audit.

use super::*;

/// Runs one block through the real `process` entry and returns the left/right output planes.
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

/// The output of a prefetch block (`kPlaying == 0`) must not be cleared by the real-time transport
/// state. Regression of the "0.7 s hole at the start": ASIO Guard prefetches before playback and
/// that output is played later, so `kPlaying` at that moment is unrelated to content correctness.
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

/// New gate-clearing semantics: a block must not output repeated content again, only the fade-out
/// of the previous block's tail. The criterion is "monotonic decay and a zero block end", not "every
/// sample is zero", because declicking requires fading to zero and a short block (< 1.3 ms) is
/// entirely that fade.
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

/// The same real-time interval delivered repeatedly: the first sounds, then silence. Conservative
/// "silence the first block" would swallow the real first block; interval dedup satisfies both
/// "the first must be heard" and "a stopped cursor does not hum".
#[test]
fn a_repeated_realtime_block_is_silenced_after_the_first_occurrence() {
    let mut processor = Processor::create().unwrap();
    processor
        .extension_owner
        .note_binding_window_closed_without_ara();
    let (first, _) = run_stream_block(&mut processor, 0, 0, 0, 8, 0.5);
    assert_eq!(first, vec![0.5; 8], "首次出现的区间必须出音");
    // T20: single-block jitter does not silence: the gate fades out only after two consecutive
    // non-advancing blocks, otherwise a mid-playback jitter would be a 1.3 ms dropout ("random
    // click").
    let (second, _) = run_stream_block(&mut processor, 0, 0, 0, 8, 0.5);
    assert_eq!(second, vec![0.5; 8], "单块重复仍要出声（抖动不该变成咔）");
    let (third, _) = run_stream_block(&mut processor, 0, 0, 0, 8, 0.5);
    assert_gate_faded_out(&third, "连续不推进才允许静音");
    let diagnostics = processor.extension_owner.block_diagnostics_json(0);
    assert_eq!(diagnostics["streams"]["realtime"]["gate_cleared"], 1);
}

/// FL Studio shape: it keeps `kPlaying = 1` after stopping, and a block arriving repeatedly must not
/// sound repeatedly. The old gate cleared output only when `kPlaying == 0`, so a host that kept 1
/// rewrote the same snapshot segment every block at a pinned position.
#[test]
fn a_pinned_block_with_playing_one_is_silenced_after_the_first_occurrence() {
    let mut processor = Processor::create().unwrap();
    processor
        .extension_owner
        .note_binding_window_closed_without_ara();
    let playing = hifishifter_plugin::audio_abi::PROCESS_CONTEXT_PLAYING;
    let (first, _) = run_stream_block(&mut processor, 0, playing, 0, 8, 0.5);
    assert_eq!(first, vec![0.5; 8], "首次出现的区间必须出音");
    // T20: same debounce as above: silent only after two non-advancing blocks.
    let (second, _) = run_stream_block(&mut processor, 0, playing, 0, 8, 0.5);
    assert_eq!(second, vec![0.5; 8], "单块重复仍要出声");
    let (third, _) = run_stream_block(&mut processor, 0, playing, 0, 8, 0.5);
    assert_gate_faded_out(&third, "kPlaying 常置 1 不能把同一位置的重复块变成连续输出");
    let diagnostics = processor.extension_owner.block_diagnostics_json(0);
    assert_eq!(diagnostics["streams"]["realtime"]["gate_cleared"], 1);
}

/// When prefetch and real-time interleave, capture follows only the elected stream and the start
/// window is complete.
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

/// VEGAS shape: 1 frame, in-place, pass-through plus verbose audit; the output must stay finite.
/// The audit used to write NaN into the output plane shared with the input and the pass-through
/// branch skipped the copy when `source == target`, so the host level meter showed +inf dB. Here one
/// `AudioBusBuffers` is both input and output with the audit on; samples must stay bit-identical
/// and finite.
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
    // The audit is enabled on this thread only, so parallel cases are not affected.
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
