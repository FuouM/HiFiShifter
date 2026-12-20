use super::*;

/// An output source switch must be de-clicked (first block as-is, second block no step): a kind
/// change fades even when the previous pass ended on another source.
#[test]
fn a_source_kind_change_on_the_first_block_still_fades() {
    let owner = insert_owner();
    // Record first: the first-block fade-in only applies to the Capture playback path (material).
    record(&owner, 256);
    owner.sync_raw_tape();
    let stream = ProcessStream::Realtime;
    // T-S1-4: the block must cover the whole 20 ms Raw -> Processed crossfade band.
    let frames = super::OUTPUT_WIDE_CROSSFADE_FRAMES;
    // The buffer must outlive `apply_output_declick` (a temporary Vec would dangle).
    let mut first_left = vec![0.5_f32; frames];
    let mut first_right = vec![0.5_f32; frames];
    let mut first_planes = [first_left.as_mut_ptr(), first_right.as_mut_ptr()];
    let mut first = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: first_planes.as_mut_ptr(),
    };

    // First block: a real first block (kind 4 = Raw, content we computed ourselves).
    //
    // Computed content starts at an arbitrary phase, so a real first block fades in over
    // `OUTPUT_FIRST_BLOCK_FADE_FRAMES` (5 ms); only pass-through is output as-is.
    owner.output_token[stream.index()].store(4, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(
            stream,
            &mut crate::audio_abi::output_bus(&mut first),
            frames,
        )
    };
    assert!(
        first_left[0] < 0.05,
        "首块必须从零附近起（实测 {}）",
        first_left[0]
    );
    let fade = super::OUTPUT_FIRST_BLOCK_FADE_FRAMES;
    assert!(
        (first_left[fade - 1] - 0.5).abs() < 1e-3,
        "首块淡入必须在 {} 帧内到满幅（实测 {}）",
        fade,
        first_left[fade - 1]
    );
    assert_eq!(
        &first_left[fade..],
        &vec![0.5_f32; frames - fade][..],
        "淡入之后必须保持满幅"
    );

    // Second block: switch to Processed (kind 2) with completely different content.
    let mut second_left = vec![1.0_f32; frames];
    let mut second_right = vec![1.0_f32; frames];
    let mut second_planes = [second_left.as_mut_ptr(), second_right.as_mut_ptr()];
    let mut second = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: second_planes.as_mut_ptr(),
    };
    owner.output_token[stream.index()].store(2, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(
            stream,
            &mut crate::audio_abi::output_bus(&mut second),
            frames,
        )
    };
    // The start must still be near the old value (0.5 heading to 1.0), not 1.0 at the first frame.
    assert!(
        second_left[0] < 0.9,
        "源切换的第一帧必须留在旧值附近（实测 {}）",
        second_left[0]
    );
    assert!(
        second_left[frames - 1] > 0.9,
        "淡化的最后一帧必须到达新值（实测 {}）",
        second_left[frames - 1]
    );
    // Equal power: about 1.06 at the midpoint, above the linear blend's 0.75 (no energy dip).
    let middle = second_left[frames / 2];
    let expected = 0.5 * std::f32::consts::FRAC_1_SQRT_2 + 1.0 * std::f32::consts::FRAC_1_SQRT_2;
    assert!(
        (middle - expected).abs() < 0.02,
        "中点必须落在等功率交叠区（期望 ≈ {expected:.3}，实测 {middle}）"
    );
    assert!(
        middle > 0.85,
        "等功率的中点必须显著高于线性混合的 0.75（实测 {middle}）"
    );
}

/// A stream whose previous pass stopped on another source must fade its first block too
/// (`first_kind != kind`, not the "real first block as-is" branch).
#[test]
fn a_carryover_source_kind_still_triggers_a_fade() {
    let owner = insert_owner();
    // Same: the first-block fade-in only applies on the Capture playback path.
    record(&owner, 256);
    owner.sync_raw_tape();
    let stream = ProcessStream::Realtime;
    // The block must fit the 5 ms first-block fade band.
    let frames = super::OUTPUT_FIRST_BLOCK_FADE_FRAMES;
    let mut tail_left = vec![0.5_f32; frames];
    let mut tail_right = vec![0.5_f32; frames];
    let mut tail_planes = [tail_left.as_mut_ptr(), tail_right.as_mut_ptr()];
    let mut tail = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: tail_planes.as_mut_ptr(),
    };

    // Previous pass: Raw output (kind 4), leaving 0.5 in the tail.
    owner.output_token[stream.index()].store(4, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(stream, &mut crate::audio_abi::output_bus(&mut tail), frames)
    };
    // The previous first block was `Raw` (computed): it fades in over 5 ms, then full scale.
    let fade = super::OUTPUT_FIRST_BLOCK_FADE_FRAMES;
    assert!(
        tail_left[0] < 0.05,
        "首块必须从零附近起（实测 {}）",
        tail_left[0]
    );
    assert_eq!(
        &tail_left[fade..],
        &vec![0.5_f32; frames - fade][..],
        "淡入之后必须保持满幅"
    );

    // This pass: the first block is Processed (kind 2) directly, content 1.0.
    let mut left = vec![1.0_f32; frames];
    let mut right = vec![1.0_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    owner.output_token[stream.index()].store(2, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(
            stream,
            &mut crate::audio_abi::output_bus(&mut output),
            frames,
        )
    };
    assert!(
        left[0] < 0.9,
        "上一轮停在另一种源上时，本轮首块必须淡化（实测 {}）",
        left[0]
    );
}

/// A pass-through first block must be output as-is: it is the host's own continuous signal.
#[test]
fn a_passthrough_first_block_is_left_verbatim() {
    let owner = insert_owner();
    record(&owner, 256);
    owner.sync_raw_tape();
    let stream = ProcessStream::Realtime;
    let frames = 64;
    let mut left = vec![0.5_f32; frames];
    let mut right = vec![0.5_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // Kind 6 = `PassThrough` (host dry sound).
    owner.output_token[stream.index()].store(6, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(stream, &mut crate::audio_abi::output_bus(&mut bus), frames)
    };
    assert_eq!(left, vec![0.5_f32; frames], "透传首块必须逐样本原样输出");
}
/// "Pass-through host dry sound -> processed result" must fade in, not crossfade (two different
/// contents would sound as two voices).
#[test]
fn a_passthrough_to_processed_switch_fades_in_instead_of_crossfading() {
    let owner = insert_owner();
    let stream = ProcessStream::Realtime;
    let frames = super::OUTPUT_DECLICK_FRAMES;
    let mut host_left = vec![0.8_f32; frames];
    let mut host_right = vec![0.8_f32; frames];
    let mut host_planes = [host_left.as_mut_ptr(), host_right.as_mut_ptr()];
    let mut host = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: host_planes.as_mut_ptr(),
    };

    // First block: host dry sound passes through (kind 5 = PendingSynthesis).
    owner.output_token[stream.index()].store(5, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(stream, &mut crate::audio_abi::output_bus(&mut host), frames)
    };
    assert_eq!(host_left, vec![0.8; frames], "透传首块原样输出");

    // Second block: the processed result (kind 2), content 0.3.
    let mut left = vec![0.3_f32; frames];
    let mut right = vec![0.3_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = crate::audio_abi::AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    owner.output_token[stream.index()].store(2, std::sync::atomic::Ordering::Release);
    unsafe {
        owner.apply_output_declick(
            stream,
            &mut crate::audio_abi::output_bus(&mut output),
            frames,
        )
    };

    // Pure fade-in gives about 0.15 at t = 0.5; a dry/result overlay would give about 0.55.
    let mid = left[frames / 2];
    assert!(
        mid < 0.25,
        "透传到处理结果必须淡入而不是叠加（中点实测 {mid}）"
    );
    assert_eq!(
        left[frames - 1],
        0.3,
        "淡入结束必须精确落在新值上（实测 {}）",
        left[frames - 1]
    );
}
