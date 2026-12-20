// Behaviour fixtures for the CLAP audio and transport adaptation.
use super::*;
use crate::abi::{
    clap_audio_buffer_t, clap_event_header_t, clap_event_transport_t, transport_flags,
};

fn transport(flags: u32, seconds: f64) -> clap_event_transport_t {
    clap_event_transport_t {
        header: clap_event_header_t {
            size: 0,
            time: 0,
            space_id: 0,
            type_: 9,
            flags: 0,
        },
        flags,
        song_pos_beats: 0,
        song_pos_seconds: (seconds * CLAP_SECTIME_FACTOR) as i64,
        tempo: 120.0,
        tempo_inc: 0.0,
        loop_start_beats: 0,
        loop_end_beats: 0,
        loop_start_seconds: 0,
        loop_end_seconds: 0,
        bar_start: 0,
        bar_number: 0,
        tsig_num: 4,
        tsig_denom: 4,
    }
}

#[test]
fn a_stopped_host_does_not_infer_playing_from_steady_time() {
    let state = AudioState::default();
    state.set_sample_rate(48_000.0);
    state.set_render_mode(0);
    let event = transport(transport_flags::HAS_SECONDS_TIMELINE, 2.0);
    let process = clap_process_t {
        steady_time: 96_000,
        frames_count: 128,
        transport: &event,
        audio_inputs: std::ptr::null(),
        audio_outputs: std::ptr::null_mut(),
        audio_inputs_count: 0,
        audio_outputs_count: 0,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    let context = state
        .block_context(&process)
        .expect("transport 在场 ⇒ 一定有上下文");
    assert!(!context.playing, "steady_time 前进不能推断出“在播”");
    assert_eq!(context.project_time_samples, 96_000);
    assert!(
        context.continuous.is_none(),
        "steady_time 是回调稳态计数，不是工程连续时间"
    );
    assert!(context.music.is_none(), "宿主只给了秒轴");
}

#[test]
fn a_host_without_transport_gives_no_context_instead_of_position_zero() {
    // Hard criterion: a null transport was once translated to `project_time_samples = 0`, which
    // made offline blocks read from the snapshot start. It must follow the same path as VST3's
    // process_context == nullptr.
    let state = AudioState::default();
    state.set_sample_rate(48_000.0);
    let process = clap_process_t {
        steady_time: 100,
        frames_count: 128,
        transport: std::ptr::null(),
        audio_inputs: std::ptr::null(),
        audio_outputs: std::ptr::null_mut(),
        audio_inputs_count: 0,
        audio_outputs_count: 0,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert!(
        state.block_context(&process).is_none(),
        "空 transport 必须映射成“没有时间事实”"
    );
}

#[test]
fn a_transport_without_either_timeline_gives_no_context_instead_of_position_zero() {
    // A transport may give only tempo / meter (both position axes absent): the position is
    // unknowable, and inventing 0 is the same data-correctness failure as for a null transport.
    // It must map to `None` as well.
    let state = AudioState::default();
    state.set_sample_rate(48_000.0);
    state.set_render_mode(0);
    let event = transport(transport_flags::HAS_TEMPO, 0.0);
    let process = clap_process_t {
        steady_time: 100,
        frames_count: 128,
        transport: &event,
        audio_inputs: std::ptr::null(),
        audio_outputs: std::ptr::null_mut(),
        audio_inputs_count: 0,
        audio_outputs_count: 0,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert!(
        state.block_context(&process).is_none(),
        "没有位置轴的 transport 必须映射成“没有时间事实”"
    );
}

#[test]
fn offline_render_is_only_reported_when_the_host_says_so() {
    let state = AudioState::default();
    state.set_sample_rate(48_000.0);
    state.set_render_mode(0);
    assert!(!state.is_offline());
    state.set_render_mode(crate::abi::CLAP_RENDER_OFFLINE);
    assert!(state.is_offline());
    state.set_render_mode(0);
    assert!(!state.is_offline());
}

#[test]
fn constant_mask_never_replaces_reading_the_input() {
    let mut left = vec![1.0_f32; 4];
    let mut right = vec![2.0_f32; 4];
    let mut in_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut out_left = vec![0.0_f32; 4];
    let mut out_right = vec![0.0_f32; 4];
    let mut out_planes = [out_left.as_mut_ptr(), out_right.as_mut_ptr()];
    let input = clap_audio_buffer_t {
        data32: in_planes.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: u64::MAX,
    };
    let output = clap_audio_buffer_t {
        data32: out_planes.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let process = clap_process_t {
        steady_time: 0,
        frames_count: 4,
        transport: std::ptr::null(),
        audio_inputs: &input,
        audio_outputs: &output as *const _ as *mut _,
        audio_inputs_count: 1,
        audio_outputs_count: 1,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert!(unsafe { process_block(&process) });
    assert_eq!(out_left, vec![1.0; 4]);
    assert_eq!(out_right, vec![2.0; 4]);
}

#[test]
fn f64_is_silenced_but_still_succeeds() {
    let mut left = vec![1.0_f64; 4];
    let mut planes = [left.as_mut_ptr()];
    let input = clap_audio_buffer_t {
        data32: std::ptr::null_mut(),
        data64: planes.as_mut_ptr(),
        channel_count: 1,
        latency: 0,
        constant_mask: 0,
    };
    let output = clap_audio_buffer_t {
        data32: std::ptr::null_mut(),
        data64: planes.as_mut_ptr(),
        channel_count: 1,
        latency: 0,
        constant_mask: 0,
    };
    let process = clap_process_t {
        steady_time: 0,
        frames_count: 4,
        transport: std::ptr::null(),
        audio_inputs: &input,
        audio_outputs: &output as *const _ as *mut _,
        audio_inputs_count: 1,
        audio_outputs_count: 1,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert!(unsafe { process_block(&process) });
    assert_eq!(left, vec![0.0; 4]);
}

#[test]
fn two_instances_keep_independent_sample_rates_and_render_modes() {
    // Hard criterion: rate/render/transport used to be process-level statics, so a second
    // instance activating in the same host process overwrote the first. Multiple instances are
    // the norm in a DAW.
    let realtime = AudioState::default();
    realtime.set_sample_rate(48_000.0);
    assert!(realtime.set_render_mode(crate::abi::CLAP_RENDER_REALTIME));

    let offline = AudioState::default();
    offline.set_sample_rate(96_000.0);
    assert!(offline.set_render_mode(crate::abi::CLAP_RENDER_OFFLINE));

    assert_eq!(realtime.sample_rate(), 48_000.0);
    assert!(!realtime.is_offline());
    assert_eq!(offline.sample_rate(), 96_000.0);
    assert!(offline.is_offline());
    // `is_offline`: the observation bit lives only in the capture store; this struct only
    // answers "is it offline render mode right now".
}

#[test]
fn in_place_buffers_are_passed_through_without_cross_channel_corruption() {
    // Input and output share one memory block: a "read one, write one" implementation would read
    // data overwritten by the left channel. The channels use different waveforms, compared per
    // sample.
    let mut left = vec![1.0_f32, 2.0, 3.0, 4.0];
    let mut right = vec![10.0_f32, 20.0, 30.0, 40.0];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let buffer = clap_audio_buffer_t {
        data32: planes.as_mut_ptr(),
        data64: std::ptr::null_mut(),
        channel_count: 2,
        latency: 0,
        constant_mask: 0,
    };
    let process = clap_process_t {
        steady_time: 0,
        frames_count: 4,
        transport: std::ptr::null(),
        audio_inputs: &buffer,
        audio_outputs: &buffer as *const _ as *mut _,
        audio_inputs_count: 1,
        audio_outputs_count: 1,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert!(unsafe { process_block(&process) });
    assert_eq!(left, vec![1.0, 2.0, 3.0, 4.0]);
    assert_eq!(right, vec![10.0, 20.0, 30.0, 40.0]);
}

#[test]
fn a_beats_only_transport_still_yields_music_tempo_and_loop() {
    // Beat axis: REAPER's CLAP transport measurably gives only HAS_BEATS_TIMELINE + HAS_TEMPO;
    // an implementation that only accepts seconds keeps project_time_samples at 0 there, so beats
    // + tempo must convert to the same project position.
    let state = AudioState::default();
    state.set_sample_rate(48_000.0);
    let mut event = transport(
        transport_flags::HAS_BEATS_TIMELINE
            | transport_flags::HAS_TEMPO
            | transport_flags::HAS_TIME_SIGNATURE
            | transport_flags::IS_PLAYING
            | transport_flags::IS_LOOP_ACTIVE,
        0.0,
    );
    event.song_pos_beats = (8.0 * crate::abi::CLAP_BEATTIME_FACTOR) as i64;
    event.loop_start_beats = (4.0 * crate::abi::CLAP_BEATTIME_FACTOR) as i64;
    event.loop_end_beats = (12.0 * crate::abi::CLAP_BEATTIME_FACTOR) as i64;
    let process = clap_process_t {
        steady_time: 0,
        frames_count: 128,
        transport: &event,
        audio_inputs: std::ptr::null(),
        audio_outputs: std::ptr::null_mut(),
        audio_inputs_count: 0,
        audio_outputs_count: 0,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    let context = state
        .block_context(&process)
        .expect("beats 轴也是 transport");
    assert!(context.playing);
    assert_eq!(context.music, Some(8.0));
    assert_eq!(context.tempo, Some(120.0));
    // 8 beats @ 120 BPM = 4 s => 4 × 48 kHz
    assert_eq!(context.project_time_samples, 192_000);
    assert_eq!(context.time_signature, Some((4, 4)));
    assert!(context.cycle_valid && context.cycle_active);
    assert_eq!(context.cycle_start_music, 4.0);
    assert_eq!(context.cycle_end_music, 12.0);
}

#[test]
fn an_unsupported_output_layout_is_reported_before_any_rendering() {
    // The port table declares one output; extra buses are not overwritten by AudioBlock, so the
    // layout is rejected as a whole and every bus is zeroed (same outcome as VST3's
    // UnsupportedFormat).
    let mut left = [9.0_f32; 4];
    let mut right = [9.0_f32; 4];
    let mut extra = [9.0_f32; 4];
    let mut first = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut second = [extra.as_mut_ptr()];
    let mut buses = [
        clap_audio_buffer_t {
            data32: first.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        },
        clap_audio_buffer_t {
            data32: second.as_mut_ptr(),
            data64: std::ptr::null_mut(),
            channel_count: 1,
            latency: 0,
            constant_mask: 0,
        },
    ];
    let process = clap_process_t {
        steady_time: 0,
        frames_count: 4,
        transport: std::ptr::null(),
        audio_inputs: std::ptr::null(),
        audio_outputs: buses.as_mut_ptr(),
        audio_inputs_count: 0,
        audio_outputs_count: 2,
        in_events: std::ptr::null(),
        out_events: std::ptr::null(),
    };
    assert!(!output_layout_supported(&process));
    assert!(unsafe { silence_outputs(&process) });
    assert_eq!(left, [0.0; 4]);
    assert_eq!(right, [0.0; 4]);
    assert_eq!(extra, [0.0; 4]);
}
