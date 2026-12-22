//! Tests of the `process` buffer layout, invalid input and bus negotiation.

use super::*;

/// Calls process through the real interface sub-object so tests do not bypass the product vtable.
fn run(data: *mut ProcessData) -> TResult {
    let mut processor = Processor::create().unwrap();
    // SAFETY: this test owns the processor and SDK-layout data; buffers live for the call.
    unsafe { (AUDIO_VTBL.process)(audio_ptr(&mut *processor), data.cast()) }
}

/// A no-op implementation leaves old audio; a wrong block length overwrites the tail sentinel.
#[test]
fn process_clears_exactly_the_requested_frames() {
    let mut left = [0.75_f32, 0.75, 123.0];
    let mut right = [-0.5_f32, -0.5, 456.0];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let mut data = ProcessData {
        num_samples: 2,
        num_outputs: 1,
        outputs: &raw mut output,
        ..Default::default()
    };
    assert_eq!(run(&raw mut data), K_RESULT_OK);
    assert_eq!(left, [0.0, 0.0, 123.0]);
    assert_eq!(right, [0.0, 0.0, 456.0]);
    assert_eq!(output.silence_flags, 3);
}

/// Invalid host data must not be reported as success by a no-op implementation.
#[test]
fn process_rejects_invalid_counts_and_missing_bus_storage() {
    assert_eq!(run(std::ptr::null_mut()), K_INVALID_ARGUMENT);
    for data in [
        ProcessData {
            num_samples: -1,
            ..Default::default()
        },
        ProcessData {
            num_outputs: -1,
            ..Default::default()
        },
        ProcessData {
            num_inputs: -1,
            ..Default::default()
        },
        ProcessData {
            num_samples: 1,
            num_outputs: 1,
            ..Default::default()
        },
        ProcessData {
            num_samples: 1,
            num_inputs: 1,
            ..Default::default()
        },
    ] {
        let mut data = data;
        assert_eq!(run(&raw mut data), K_INVALID_ARGUMENT);
    }
}

/// A zero-frame parameter flush and no buses are legal and must not dereference a null address.
#[test]
fn process_accepts_zero_frame_flush_and_no_output() {
    let mut flush = ProcessData {
        num_outputs: 1,
        ..Default::default()
    };
    assert_eq!(run(&raw mut flush), K_RESULT_OK);
    let mut empty = ProcessData {
        num_samples: 32,
        ..Default::default()
    };
    assert_eq!(run(&raw mut empty), K_RESULT_OK);
}

/// 64-bit samples are not processed but must not make the host kick the plugin out of the chain:
/// silence by real width, return OK, and never dereference an f64 plane as f32.
#[test]
fn process_silences_sample64_instead_of_leaving_the_chain() {
    let mut samples = [0.25_f64, 0.5];
    let mut planes = [samples.as_mut_ptr(), samples.as_mut_ptr()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr().cast(),
    };
    let mut data = ProcessData {
        symbolic_sample_size: 1,
        num_samples: 2,
        num_outputs: 1,
        outputs: &raw mut output,
        ..Default::default()
    };
    assert_eq!(run(&raw mut data), K_RESULT_OK);
    assert_eq!(samples, [0.0, 0.0]);
    assert_eq!(output.silence_flags, 3);
}

/// The SDK allows an inactive plane to be null, but with channels the plane array must not be
/// missing.
#[test]
fn process_skips_inactive_planes_but_rejects_missing_arrays() {
    let mut samples = [1.0_f32, 2.0];
    let mut planes = [samples.as_mut_ptr(), std::ptr::null_mut()];
    let mut output = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let mut data = ProcessData {
        num_samples: 2,
        num_outputs: 1,
        outputs: &raw mut output,
        ..Default::default()
    };
    assert_eq!(run(&raw mut data), K_RESULT_OK);
    assert_eq!(samples, [0.0, 0.0]);
    assert_eq!(output.silence_flags, 3);
    output.channel_buffers = std::ptr::null_mut();
    data.outputs = &raw mut output;
    assert_eq!(run(&raw mut data), K_INVALID_ARGUMENT);
}

/// All input shapes are validated first; invalid input must not leave the output buffer partially
/// written.
#[test]
fn process_rejects_invalid_input_before_touching_output() {
    // Three planes: the cases below declare a 3-channel input (wide buses are now accepted).
    let mut input_planes = [
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    ];
    for (channels, missing_array, expected) in [
        (-1, false, K_INVALID_ARGUMENT),
        // Mono is a legal bus shape (common for vocal tracks); rejecting it made hosts bypass the
        // plugin silently.
        (1, false, K_RESULT_OK),
        (2, true, K_INVALID_ARGUMENT),
        (2, false, K_RESULT_OK),
        (0, true, K_RESULT_OK),
        // Inputs wider than stereo are accepted: refusing makes the host kick the plugin out of the
        // slot (5.1 / 7.1 tracks). Only the first two channels are read.
        (3, false, K_RESULT_OK),
    ] {
        let mut left = [0.25_f32, 0.5];
        let mut right = [0.75_f32, 1.0];
        let mut output_planes = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut input = AudioBusBuffers {
            num_channels: channels,
            silence_flags: 0,
            channel_buffers: if missing_array {
                std::ptr::null_mut()
            } else {
                input_planes.as_mut_ptr()
            },
        };
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: output_planes.as_mut_ptr(),
        };
        let mut data = ProcessData {
            num_samples: 2,
            num_inputs: 1,
            num_outputs: 1,
            inputs: &raw mut input,
            outputs: &raw mut output,
            ..Default::default()
        };
        assert_eq!(run(&raw mut data), expected);
        if expected != K_RESULT_OK {
            assert_eq!(left, [0.25, 0.5]);
            assert_eq!(right, [0.75, 1.0]);
            assert_eq!(output.silence_flags, 0);
        } else {
            assert_eq!(left, [0.0, 0.0]);
            assert_eq!(right, [0.0, 0.0]);
        }
    }
}

/// With multiple buses or non-stereo unimplemented, negotiation must not pretend to be complete.
#[test]
fn bus_negotiation_rejects_unsupported_arrangements() {
    let mut processor = Processor::create().unwrap();
    let mut stereo = 3_u64;
    let mut mono = 1_u64;
    let mut surround = 0x3F_u64;
    // SAFETY: the real processor and the arrangement arrays live during negotiation.
    unsafe {
        let this = audio_ptr(&mut *processor);
        assert_eq!(
            audio_set_bus_arrangements(this, &raw mut stereo, 1, &raw mut stereo, 1),
            K_RESULT_OK
        );
        // Mono in/out and mono in + stereo out are accepted: mono vocal tracks are very common and
        // refusing kicked the plugin out of the chain.
        assert_eq!(
            audio_set_bus_arrangements(this, &raw mut mono, 1, &raw mut mono, 1),
            K_RESULT_OK
        );
        assert_eq!(
            audio_set_bus_arrangements(this, &raw mut mono, 1, &raw mut stereo, 1),
            K_RESULT_OK
        );
        assert_eq!(
            audio_set_bus_arrangements(this, &raw mut stereo, 0, &raw mut stereo, 1),
            K_RESULT_FALSE
        );
        assert_eq!(
            audio_set_bus_arrangements(this, std::ptr::null_mut(), 1, &raw mut stereo, 1),
            K_INVALID_ARGUMENT
        );
        // `getBusInfo` must report the negotiated channel count faithfully (a hardcoded 2 lied to
        // the host on mono tracks). The last successful negotiation is mono in + stereo out, so
        // input 1, output 2.
        let component = (&mut *processor) as *mut Processor as *mut c_void;
        let mut input_info = std::mem::zeroed::<BusInfo>();
        assert_eq!(
            component_get_bus_info(component, 0, 0, 0, &raw mut input_info),
            K_RESULT_OK
        );
        assert_eq!(
            input_info.channel_count, 1,
            "协商为单声道输入 ⇒ 报告 1 声道"
        );
        let mut output_info = std::mem::zeroed::<BusInfo>();
        assert_eq!(
            component_get_bus_info(component, 0, 1, 0, &raw mut output_info),
            K_RESULT_OK
        );
        assert_eq!(
            output_info.channel_count, 2,
            "协商为立体声输出 ⇒ 报告 2 声道"
        );

        // Surround is accepted (kept last so it does not affect the "last successful negotiation"
        // assertion above): partial work in the slot beats vanishing; only the first two channels
        // are processed (see `PlaybackSnapshot::copy_block` / `audio_abi::clear_outputs`).
        assert_eq!(
            audio_set_bus_arrangements(this, &raw mut surround, 1, &raw mut surround, 1),
            K_RESULT_OK
        );
    }
}

/// An invalid setup must not let later callbacks use an invalid sample rate or block size.
#[test]
fn setup_rejects_invalid_rate_block_and_format() {
    let mut processor = Processor::create().unwrap();
    // SAFETY: the real processor and the setup POD live for the call.
    unsafe {
        let this = audio_ptr(&mut *processor);
        assert_eq!(
            audio_setup_processing(this, std::ptr::null_mut()),
            K_INVALID_ARGUMENT
        );
        for (rate, block, format, expected) in [
            (44100.0, 512, 0, K_RESULT_OK),
            (f64::NAN, 512, 0, K_INVALID_ARGUMENT),
            (0.0, 512, 0, K_INVALID_ARGUMENT),
            (44100.0, -1, 0, K_INVALID_ARGUMENT),
            // Non-32-bit float is accepted: process silences by real width and stays in the chain
            // (see `silence_unsupported_sample_size`).
            (44100.0, 512, 1, K_RESULT_OK),
            // 96k is accepted (internal snapshots at 44.1/48k, output linearly resampled).
            (96000.0, 512, 0, K_RESULT_OK),
            (192000.0, 512, 0, K_RESULT_OK),
            // Below 44.1k is accepted too (aligned with the 8k lower bound of `render::source`):
            // internal snapshots stay at 44.1/48k and output is linearly resampled (downsampling
            // with images, a warning is logged).
            (8000.0, 512, 0, K_RESULT_OK),
            (22050.0, 512, 0, K_RESULT_OK),
            // Rates outside the source read domain are still rejected: the resampling ratio would
            // be meaningless.
            (4000.0, 512, 0, K_RESULT_FALSE),
            (768000.0, 512, 0, K_RESULT_FALSE),
        ] {
            let mut setup = ProcessSetup {
                process_mode: 0,
                symbolic_sample_size: format,
                max_samples_per_block: block,
                sample_rate: rate,
            };
            assert_eq!(audio_setup_processing(this, &raw mut setup), expected);
        }
    }
}
