//! End-to-end tests of the Capture path through the real `process` entry.

use super::*;

/// Capture path end to end: host audio during playback is recorded onto the plugin timeline by
/// `projectTimeSamples`. This case tests the wiring (how the input bus is read, how
/// `ProcessContext` is used, which route the output takes), which the mechanism tests of
/// `capture::` cannot catch.
#[test]
fn the_capture_path_records_the_host_playback_at_its_project_positions() {
    let mut processor = Processor::create().unwrap();
    // Take the raw pointer first: `process` needs `*mut Processor` while the owner is borrowed
    // from the same object.
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: the processor lives for this case; extension_owner is its field.
    let owner = unsafe { &(*raw).extension_owner };
    // Still unbound after the grace period => this instance is in Capture form.
    owner.note_binding_window_closed_without_ara();
    assert_eq!(
        owner.mode(),
        hifishifter_plugin::render::extension::InstanceMode::Capture,
        "未绑定 ARA 的实例必须被判成 Capture，否则下面这条通路根本不会被走到"
    );
    owner.set_setup_sample_rate(48_000.0);
    owner
        .capture()
        .start()
        .expect("48 kHz 已声明，可以开始录制");

    let block_frames = 8_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.5_f32; block_frames].into_boxed_slice());
    // The first process block carries one-time lazy initialization (1 alloc/dealloc measured on
    // macOS, 0 on Linux/Windows); the measurement window starts after it so the invariant "steady
    // state audio thread does not allocate" is what is judged.
    for block in 0..4_i64 {
        let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
        let mut input = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: input_planes.as_mut_ptr(),
        };
        let mut left = [0.0_f32; 8];
        let mut right = [0.0_f32; 8];
        let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 3,
            channel_buffers: output_planes.as_mut_ptr(),
        };
        let mut context = hifishifter_plugin::audio_abi::ProcessContext {
            // kPlaying must be set: when stopped the host still processes at a fixed cursor.
            state: 1 << 1,
            sample_rate: 48_000.0,
            project_time_samples: block * block_frames as i64,
            ..Default::default()
        };
        let mut data = ProcessData {
            process_mode: 0,
            num_samples: block_frames as i32,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &raw mut input,
            outputs: &raw mut output,
            process_context: &raw mut context,
            ..Default::default()
        };
        let allocations = if block == 0 {
            // Warm-up: let one-time initialization finish outside the measurement window.
            let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
            assert_eq!(result, K_RESULT_OK);
            0
        } else {
            hifishifter_plugin::test_support::begin();
            let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
            let allocations = hifishifter_plugin::test_support::end();
            assert_eq!(result, K_RESULT_OK);
            allocations
        };
        // Recording must pass through (default monitoring): the user hears the host audio, not an
        // old snapshot.
        assert_eq!(allocations, 0, "录制路径不得在音频线程上分配");
        assert_eq!(
            left, [0.5_f32; 8],
            "录制中必须把宿主输入原样送出去（monitor 默认开）"
        );
        assert_eq!(right, [0.5_f32; 8]);
    }

    let take = owner.capture().stop().expect("应当产生一个 take");
    let (timeline, regions, sources) = owner.capture().render_input().expect("有素材");
    assert_eq!(timeline.clips.len(), 1, "四个连续块应合成一个片段");
    assert_eq!(regions.len(), 1);
    assert_eq!(sources.len(), 1);
    let clip = &timeline.clips[0];
    // 32 frames @ 48 kHz = 0.000667 s, starting at project position 0.
    assert!(clip.start_sec.abs() < 1e-12);
    assert!((clip.length_sec - 32.0 / 48_000.0).abs() < 1e-12);
    assert_eq!(owner.capture().status().active_take, Some(take));
}

/// With an in-place host, recording must get the host audio (not the silence mask we wrote).
/// `silence_flags` lives in the bus struct and the host may legally use one struct as input and
/// output; `clear_outputs` used to write "all silent" into it, so the next block's capture read it
/// as "no input": the plugin recorded itself as silence.
#[test]
fn in_place_buffers_still_capture_the_host_audio() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: the processor lives for this case.
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    owner.capture().start().expect("48 kHz 已声明");

    let frames = 16_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.3_f32; frames].into_boxed_slice());
    for block in 0..3_i64 {
        let mut planes = [source.as_mut_ptr(), source.as_mut_ptr()];
        let mut bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: planes.as_mut_ptr(),
        };
        let mut context = hifishifter_plugin::audio_abi::ProcessContext {
            state: 1 << 1,
            sample_rate: 48_000.0,
            project_time_samples: block * frames as i64,
            ..Default::default()
        };
        let mut data = ProcessData {
            process_mode: 0,
            num_samples: frames as i32,
            num_inputs: 1,
            num_outputs: 1,
            // in-place: input and output are the same struct (and so the same mask).
            inputs: &raw mut bus,
            outputs: &raw mut bus,
            process_context: &raw mut context,
            ..Default::default()
        };
        assert_eq!(
            unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) },
            K_RESULT_OK
        );
        assert_eq!(bus.silence_flags, 0, "in-place 时不能写下自己的静音掩码");
    }
    owner.capture().stop().expect("应当产生一个 take");
    let (_, _, sources) = owner.capture().render_input().expect("有素材");
    let plane = sources
        .values()
        .next()
        .and_then(|pcm| pcm.planes.first())
        .expect("至少要有一条平面");
    assert!(
        plane.iter().all(|sample| (*sample - 0.3).abs() < 1e-6),
        "录下来的必须是宿主的样本（in-place 下也不能变成零），实际首样本 {:?}",
        plane.first()
    );
}

/// With an in-place host (one buffer as input and output), pass-through must still sound.
/// `process` used to clear the output first, which wipes the input too under in-place; using one
/// buffer both ways is legal per the SDK, so the plugin must not clear before reading.
#[test]
fn in_place_buffers_still_pass_the_host_audio_through() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: the processor lives for this case.
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);

    let mut plane_left = [0.3_f32; 8];
    let mut plane_right = [0.6_f32; 8];
    let mut planes = [plane_left.as_mut_ptr(), plane_right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: 1 << 1,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: 8,
        num_inputs: 1,
        num_outputs: 1,
        // One buffer: this is in-place, input and output share memory.
        inputs: &raw mut bus,
        outputs: &raw mut bus,
        process_context: &raw mut context,
        ..Default::default()
    };
    assert_eq!(
        unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) },
        K_RESULT_OK
    );
    assert_eq!(
        plane_left, [0.3_f32; 8],
        "in-place 时输入必须原样留在缓冲里"
    );
    assert_eq!(plane_right, [0.6_f32; 8]);
}

/// `silence_flags` of the input bus does not mean "no input"; the samples are the fact. Capture and
/// pass-through used to treat the set bit as "no input", so a host that treats the bit as
/// "uninitialized / don't care" made recording and output fully silent while it was feeding audio.
#[test]
fn a_silence_flagged_input_bus_is_still_captured_and_passed_through() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: the processor lives for this case.
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    owner.capture().start().expect("48 kHz 已声明");

    let frames = 16_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.25_f32; frames].into_boxed_slice());
    let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
    let mut input = AudioBusBuffers {
        num_channels: 2,
        // The host claims "both channels are all zero" but the buffer holds real audio.
        silence_flags: 3,
        channel_buffers: input_planes.as_mut_ptr(),
    };
    let mut left = [0.0_f32; 16];
    let mut right = [0.0_f32; 16];
    let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 3,
        channel_buffers: output_planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: 1 << 1,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: frames as i32,
        num_inputs: 1,
        num_outputs: 1,
        inputs: &raw mut input,
        outputs: &raw mut output,
        process_context: &raw mut context,
        ..Default::default()
    };
    assert_eq!(
        unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) },
        K_RESULT_OK
    );
    assert_eq!(left, [0.25_f32; 16], "录制中必须把宿主输入原样送出去");
    assert_eq!(right, [0.25_f32; 16]);
    assert_eq!(output.silence_flags, 0, "有非零输出就不该报静音");

    owner.capture().stop().expect("应当产生一个 take");
    let (timeline, _, _) = owner.capture().render_input().expect("有素材");
    assert_eq!(timeline.clips.len(), 1, "被标成静音的输入也必须录进时间轴");
}

/// Capture does not depend on the output bus: audio must be recorded even with
/// `num_outputs == 0`. Observation and capture used to sit after the `num_outputs == 0` early
/// return, so the unrelated fact "the host did not connect our output" kept the plugin from
/// recording and `sawContext` from ever being set (the record button stayed gray).
#[test]
fn capture_happens_even_when_the_host_supplies_no_output_bus() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: the processor lives for this case.
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    owner.capture().start().expect("48 kHz 已声明");

    let frames = 16_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.4_f32; frames].into_boxed_slice());
    let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
    let mut input = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: input_planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: 1 << 1,
        sample_rate: 48_000.0,
        project_time_samples: 0,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: frames as i32,
        num_inputs: 1,
        num_outputs: 0,
        inputs: &raw mut input,
        process_context: &raw mut context,
        ..Default::default()
    };
    assert_eq!(
        unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) },
        K_RESULT_OK
    );
    let status = owner.capture().status();
    assert!(
        status.saw_context,
        "有工程位置就必须记下来，否则录制键永远是灰的"
    );
    assert!(status.saw_input, "有输入总线就必须记下来");
    owner.capture().stop().expect("应当产生一个 take");
    assert_eq!(
        owner
            .capture()
            .render_input()
            .map(|(t, _, _)| t.clips.len()),
        Some(1),
        "没有输出总线也必须录到音频"
    );
}

/// When not recording, the Capture path must not intervene at all: no output writes and no state
/// changes. This is the basis of "inserting into any host changes nothing"; if it wrote output
/// while idle, normally rendering instances on ARA hosts would be silenced or passed through.
#[test]
fn an_unarmed_capture_path_leaves_the_snapshot_output_alone() {
    let model = hifishifter_plugin::ara::model::ModelHandle::new();
    let mut processor = Processor::create().unwrap();
    processor
        .extension_owner
        .bind_to_document(
            model.session(),
            ara2_bridge::core::ApiGeneration::V2Final,
            ara2_bridge::plugin::ExtensionRoles::all(),
            ara2_bridge::plugin::ExtensionRoles::PLAYBACK_RENDERER,
            None,
        )
        .unwrap();
    processor.extension_owner.snapshots[0]
        .publish(hifishifter_plugin::render::snapshot::PlaybackSnapshot {
            sample_rate: 44100,
            origin_sample: 0,
            left: vec![0.7; 4],
            right: vec![0.7; 4],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    let mut source = [0.1_f32; 4];
    let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
    let mut input = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: input_planes.as_mut_ptr(),
    };
    let mut left = [9.0_f32; 4];
    let mut right = [9.0_f32; 4];
    let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 3,
        channel_buffers: output_planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: 1 << 1,
        sample_rate: 44100.0,
        project_time_samples: 0,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: 4,
        num_inputs: 1,
        num_outputs: 1,
        inputs: &raw mut input,
        outputs: &raw mut output,
        process_context: &raw mut context,
        ..Default::default()
    };
    let result =
        unsafe { (AUDIO_VTBL.process)(audio_ptr(&mut *processor), (&raw mut data).cast()) };
    assert_eq!(result, K_RESULT_OK);
    assert_eq!(
        left, [0.7_f32; 4],
        "未录制时必须输出快照，而不是直通宿主输入"
    );
    assert_eq!(right, [0.7_f32; 4]);
}

/// Render bypass: after recording the plugin must publish its own snapshot, not stay silent.
/// This is the acceptance core of Capture: capture, projection and timeline can all be green while
/// the plugin makes no sound (`renders()` not counting Capture, or `prepare()` returning early for
/// lack of an ARA document). The case walks record -> stop -> `renders()` -> prepare -> read.
#[test]
fn a_recorded_take_is_rendered_and_published_through_the_snapshot_reader() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: the processor lives for this case.
    let owner = unsafe { (*raw).extension_owner.clone() };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    assert!(!owner.renders(), "还没录，不该渲染（应保持静音）");

    owner.capture().start().expect("已声明 48 kHz");
    let frames = 64_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.6_f32; frames].into_boxed_slice());
    for block in 0..8_i64 {
        let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
        let mut input = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: input_planes.as_mut_ptr(),
        };
        let mut left = [0.0_f32; 64];
        let mut right = [0.0_f32; 64];
        let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 3,
            channel_buffers: output_planes.as_mut_ptr(),
        };
        let mut context = hifishifter_plugin::audio_abi::ProcessContext {
            state: 1 << 1,
            sample_rate: 48_000.0,
            project_time_samples: block * frames as i64,
            ..Default::default()
        };
        let mut data = ProcessData {
            process_mode: 0,
            num_samples: frames as i32,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &raw mut input,
            outputs: &raw mut output,
            process_context: &raw mut context,
            ..Default::default()
        };
        let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
        assert_eq!(result, K_RESULT_OK);
    }
    owner.capture().stop().expect("应当产生一个 take");
    assert!(owner.renders(), "有素材之后必须接管渲染");

    owner.arm_capture_rendering();
    // Prepare once synchronously (production is queued by a UI timer; called directly here to avoid
    // depending on thread scheduling).
    //
    // The session need not be loaded: real-time preparation does not wait for it and publishes a
    // "no user curves" result meanwhile (the `with_curves` bit in the version forces a recompute
    // once it loads). Only offline preparation waits (see `capture_prepare_job_offline`).
    owner
        .capture_prepare_job(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        )))
        .expect("准备必须成功");

    // Read through the real reader path: a 48 kHz project lands on the 48k snapshot.
    let mut left = vec![0.0_f32; 64];
    let mut right = vec![0.0_f32; 64];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // SAFETY: the bus shape and length are guaranteed by this case; the publisher is kept by the
    // owner.
    let ready = unsafe {
        owner.snapshots[1].copy_block(
            0,
            48_000,
            &mut hifishifter_plugin::audio_abi::output_bus(&mut bus),
            64,
        )
    };
    assert!(ready, "录制之后必须有一份可读的快照");
    // No exact sample comparison: downstream is the kernel synthesis (possibly a neural vocoder);
    // the contract is "has content and is not all-zero silence".
    let energy: f32 = left.iter().chain(right.iter()).map(|s| s.abs()).sum();
    assert!(energy > 0.0, "发布出来的快照不能是全零（那就是没出音）");
}

/// A negative pre-roll is also clamped to project 0 through the real process entry. The Capture
/// unit tests prove only the state machine; this proves the real chain `audio_process_inner` ->
/// `capture_observe` -> `on_block_with_flow` clamps negative positions too.
#[test]
fn a_negative_preroll_block_is_recorded_from_project_zero() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: the processor lives for this case; extension_owner is its field.
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    owner.capture().start().unwrap();

    let block_frames = 8_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.5_f32; block_frames].into_boxed_slice());
    let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
    let mut input = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: input_planes.as_mut_ptr(),
    };
    let mut left = [0.0_f32; 8];
    let mut right = [0.0_f32; 8];
    let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 3,
        channel_buffers: output_planes.as_mut_ptr(),
    };
    let mut context = hifishifter_plugin::audio_abi::ProcessContext {
        state: 1 << 1,
        sample_rate: 48_000.0,
        // 4 frames of pre-roll + 4 frames of project content.
        project_time_samples: -4,
        ..Default::default()
    };
    let mut data = ProcessData {
        process_mode: 0,
        num_samples: block_frames as i32,
        num_inputs: 1,
        num_outputs: 1,
        inputs: &raw mut input,
        outputs: &raw mut output,
        process_context: &raw mut context,
        ..Default::default()
    };
    let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
    assert_eq!(result, K_RESULT_OK);
    let take = owner.capture().stop().unwrap();
    assert_eq!(take, 1);
    let (timeline, _, _) = owner.capture().render_input().expect("有素材");
    let clip = &timeline.clips[0];
    assert_eq!(clip.start_sec, 0.0, "负 pre-roll 不得进入 clip");
    assert!((clip.length_sec - 4.0 / 48_000.0).abs() < 1e-12);
    assert_eq!(
        owner
            .capture()
            .capture_diagnostics()
            .unwrap()
            .preroll_frames_dropped,
        4
    );
}

/// With `kPlaying` one block late, the real process entry recovers the start via the next block's
/// continuity.
#[test]
fn a_lagging_playing_bit_still_captures_the_first_process_block() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: the processor lives for this case; extension_owner is its field.
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();
    owner.set_setup_sample_rate(48_000.0);
    owner.capture().start().unwrap();

    let block_frames = 8_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.5_f32; block_frames].into_boxed_slice());
    for block in 0..2_i64 {
        let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
        let mut input = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: input_planes.as_mut_ptr(),
        };
        let mut left = [0.0_f32; 8];
        let mut right = [0.0_f32; 8];
        let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 3,
            channel_buffers: output_planes.as_mut_ptr(),
        };
        let mut context = hifishifter_plugin::audio_abi::ProcessContext {
            // Start window: the host has not set kPlaying yet.
            state: 0,
            sample_rate: 48_000.0,
            project_time_samples: block * block_frames as i64,
            ..Default::default()
        };
        let mut data = ProcessData {
            process_mode: 0,
            num_samples: block_frames as i32,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &raw mut input,
            outputs: &raw mut output,
            process_context: &raw mut context,
            ..Default::default()
        };
        let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
        assert_eq!(result, K_RESULT_OK);
    }

    let take = owner.capture().stop().unwrap();
    assert_eq!(take, 1);
    let (timeline, _, _) = owner.capture().render_input().expect("有素材");
    let clip = &timeline.clips[0];
    assert_eq!(clip.start_sec, 0.0);
    assert!(
        (clip.length_sec - 16.0 / 48_000.0).abs() < 1e-12,
        "两块都要在 take 里（第一块由 lookbehind 补回）"
    );
    assert_eq!(
        owner
            .capture()
            .capture_diagnostics()
            .unwrap()
            .pending_committed,
        1
    );
}

/// A far position left by stop/pre-render must not clear the start block to silence. The unit test
/// of `note_block_position` proves only the criterion; this proves the gating of
/// `audio_process_inner` really follows it and the output stays the host audio (when no material).
#[test]
fn a_stale_prefetch_block_does_not_silence_the_playback_start() {
    let mut processor = Processor::create().unwrap();
    let raw = (&mut *processor) as *mut Processor;
    // SAFETY: the processor lives for this case; extension_owner is its field.
    let owner = unsafe { &(*raw).extension_owner };
    owner.note_binding_window_closed_without_ara();

    let block_frames = 8_usize;
    let source: &'static mut [f32] = Box::leak(vec![0.5_f32; block_frames].into_boxed_slice());
    let mut observed = Vec::new();
    for (index, start) in [480_000_i64, 48_000].into_iter().enumerate() {
        let mut input_planes = [source.as_mut_ptr(), source.as_mut_ptr()];
        let mut input = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: input_planes.as_mut_ptr(),
        };
        let mut left = [0.0_f32; 8];
        let mut right = [0.0_f32; 8];
        let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 3,
            channel_buffers: output_planes.as_mut_ptr(),
        };
        let mut context = hifishifter_plugin::audio_abi::ProcessContext {
            state: 0,
            sample_rate: 48_000.0,
            project_time_samples: start,
            ..Default::default()
        };
        let mut data = ProcessData {
            process_mode: 0,
            num_samples: block_frames as i32,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &raw mut input,
            outputs: &raw mut output,
            process_context: &raw mut context,
            ..Default::default()
        };
        let result = unsafe { (AUDIO_VTBL.process)(audio_ptr(raw), (&raw mut data).cast()) };
        assert_eq!(result, K_RESULT_OK);
        observed.push((index, left, right));
    }
    assert_eq!(
        observed[0].1, [0.5; 8],
        "本流第一次出现 ⇒ 允许出音一次（重复由区间去重抑制）"
    );
    assert_eq!(
        observed[1].1, [0.5; 8],
        "块首从旧位置回到播放头 ⇒ 不得被旧高水位清掉"
    );
    assert_eq!(observed[1].2, [0.5; 8]);
}
