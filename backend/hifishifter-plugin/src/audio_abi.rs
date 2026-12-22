//! VST3 audio buffer and time-context ABI, contracted by native layout tests against the
//! pinned SDK.
//!
//! Design notes: docs/backend/hifishifter-plugin/audio_abi.md

use std::ffi::c_void;

/// Both SDK union members are same-size pointers; used only for kSample32.
#[repr(C)]
pub struct AudioBusBuffers {
    pub num_channels: i32,
    pub silence_flags: u64,
    pub channel_buffers: *mut *mut f32,
}

/// The full SDK ProcessData (optional pointer fields included).
#[repr(C)]
#[derive(Default)]
pub struct ProcessData {
    pub process_mode: i32,
    pub symbolic_sample_size: i32,
    pub num_samples: i32,
    pub num_inputs: i32,
    pub num_outputs: i32,
    pub inputs: *mut AudioBusBuffers,
    pub outputs: *mut AudioBusBuffers,
    pub input_parameter_changes: *mut c_void,
    pub output_parameter_changes: *mut c_void,
    pub input_events: *mut c_void,
    pub output_events: *mut c_void,
    pub process_context: *mut ProcessContext,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Chord {
    pub key_note: u8,
    pub root_note: u8,
    pub chord_mask: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FrameRate {
    pub frames_per_second: u32,
    pub flags: u32,
}

/// `ProcessContext::state` bit `kPlaying`: "playing" differs from "gave a project position" and
/// only it decides whether input arrives after recording starts.
pub const PROCESS_CONTEXT_PLAYING: u32 = 1 << 1;

/// `ProcessContext::state` bit `kRecording` (SDK `ivstprocesscontext.h:104`); only a hint.
pub const PROCESS_CONTEXT_RECORDING: u32 = 1 << 3;

/// `kCycleActive` (SDK `ivstprocesscontext.h:105`).
pub const PROCESS_CONTEXT_CYCLE_ACTIVE: u32 = 1 << 2;

/// `projectTimeMusic` valid (SDK `ivstprocesscontext.h:111`).
pub const PROCESS_CONTEXT_PROJECT_TIME_MUSIC_VALID: u32 = 1 << 9;

/// `tempo` valid (SDK `ivstprocesscontext.h:112`).
pub const PROCESS_CONTEXT_TEMPO_VALID: u32 = 1 << 10;

/// `cycleStartMusic` / `cycleEndMusic` valid (SDK `ivstprocesscontext.h:114`).
pub const PROCESS_CONTEXT_CYCLE_VALID: u32 = 1 << 12;

/// `continuousTimeSamples` valid (SDK `ivstprocesscontext.h:113`).
pub const PROCESS_CONTEXT_CONTINUOUS_VALID: u32 = 1 << 17;

/// `systemTime` valid (`kSystemTimeValid`).
pub const PROCESS_CONTEXT_SYSTEM_TIME_VALID: u32 = 1 << 8;

/// `timeSigNumerator` / `timeSigDenominator` valid (`kTimeSigValid = 1 << 13`).
pub const PROCESS_CONTEXT_TIME_SIG_VALID: u32 = 1 << 13;

/// The full SDK time context (`project_time_samples` is always valid).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ProcessContext {
    pub state: u32,
    pub sample_rate: f64,
    pub project_time_samples: i64,
    pub system_time: i64,
    pub continuous_time_samples: i64,
    pub project_time_music: f64,
    pub bar_position_music: f64,
    pub cycle_start_music: f64,
    pub cycle_end_music: f64,
    pub tempo: f64,
    pub time_sig_numerator: i32,
    pub time_sig_denominator: i32,
    pub chord: Chord,
    pub smpte_offset_subframes: i32,
    pub frame_rate: FrameRate,
    pub samples_to_next_clock: i32,
}

/// `Vst::ProcessSetup`.
#[repr(C)]
pub struct ProcessSetup {
    /// `Vst::ProcessModes`.
    pub process_mode: i32,
    /// `Vst::SymbolicSampleSizes`.
    pub symbolic_sample_size: i32,
    pub max_samples_per_block: i32,
    /// Sample rate in Hz.
    pub sample_rate: f64,
}

#[derive(Debug, Eq, PartialEq)]
pub enum BufferError {
    InvalidArgument,
    UnsupportedFormat,
}

/// Validates the supported bus shape without touching planes (a null inactive plane is legal).
fn validate_bus(bus: &AudioBusBuffers) -> Result<(), BufferError> {
    if bus.num_channels < 0 {
        return Err(BufferError::InvalidArgument);
    }
    // > 2 channels are accepted (only the first two are processed); the 64 cap keeps the
    // silence-mask shift legal.
    if bus.num_channels > 64 {
        return Err(BufferError::UnsupportedFormat);
    }
    if bus.num_channels > 0 && bus.channel_buffers.is_null() {
        return Err(BufferError::InvalidArgument);
    }
    Ok(())
}

/// Validates the bus shape first; writes no output and must not corrupt in-place input.
///
/// # Safety
/// The host provides aligned SDK structs, the declared bus/channel arrays and writable non-null
/// planes of at least `num_samples` frames (inactive planes may be null), valid for this callback.
pub unsafe fn validate(data: *mut ProcessData) -> Result<(), BufferError> {
    if data.is_null() {
        return Err(BufferError::InvalidArgument);
    }
    // SAFETY: the caller provides an SDK struct owned exclusively by this callback.
    let data = unsafe { &*data };
    if data.num_samples < 0
        || data.num_inputs < 0
        || data.num_outputs < 0
        || !(0..=2).contains(&data.process_mode)
    {
        return Err(BufferError::InvalidArgument);
    }
    if data.symbolic_sample_size != 0 || data.num_inputs > 1 || data.num_outputs > 1 {
        return Err(BufferError::UnsupportedFormat);
    }
    // A parameter flush needs no audio plane; the SDK allows output-less flush/event calls.
    if data.num_samples == 0 {
        return Ok(());
    }
    if (data.num_inputs > 0 && data.inputs.is_null())
        || (data.num_outputs > 0 && data.outputs.is_null())
    {
        return Err(BufferError::InvalidArgument);
    }
    if data.num_inputs > 0 {
        // SAFETY: the only input bus is validated non-null; only the shape is read.
        validate_bus(unsafe { &*data.inputs })?;
    }
    if data.num_outputs == 0 {
        return Ok(());
    }
    // SAFETY: the only output bus is validated non-null and the host provides the full struct.
    let output = unsafe { &*data.outputs };
    validate_bus(output)?;
    Ok(())
}

/// Translates VST3 callback data into the neutral [`crate::audio_block::AudioBlock`]. Reads
/// through raw pointers only (never a `&mut ProcessData`); `None` for no output bus or an empty
/// block.
///
/// # Safety
/// As [`validate`]: `data` points to a valid SDK struct owned by this callback, non-null planes
/// hold at least `num_samples` frames.
pub unsafe fn block_from_vst3<'a>(
    data: *mut ProcessData,
) -> Option<crate::audio_block::AudioBlock<'a>> {
    if data.is_null() {
        return None;
    }
    let num_samples = unsafe { (*data).num_samples };
    let num_inputs = unsafe { (*data).num_inputs };
    let num_outputs = unsafe { (*data).num_outputs };
    let inputs = unsafe { (*data).inputs };
    let outputs = unsafe { (*data).outputs };
    if num_samples <= 0 || num_outputs == 0 || outputs.is_null() {
        return None;
    }
    // In-place means the same bus struct: our all-silent mask on output would be read back by our
    // own capture as "no input".
    let in_place = num_inputs > 0 && !inputs.is_null() && inputs == outputs;
    let input = if num_inputs > 0 && !inputs.is_null() {
        // SAFETY: the only input bus is confirmed non-null; the header is copied by value.
        let header = unsafe { std::ptr::read(inputs) };
        // SAFETY: the pointer array in the header is host-provided and valid for this callback.
        unsafe {
            crate::audio_block::InputBus::new(
                header.channel_buffers,
                header.num_channels.max(0) as usize,
            )
        }
    } else {
        crate::audio_block::InputBus::empty()
    };
    // SAFETY: the only output bus is confirmed non-null and exclusive during this callback.
    let output = output_bus(unsafe { &mut *outputs });
    Some(crate::audio_block::AudioBlock {
        frames: num_samples as usize,
        mode: unsafe { (*data).process_mode },
        input,
        output,
        in_place,
    })
}
/// Builds the neutral plane view from a VST3 output bus.
pub fn output_bus<'a>(bus: &'a mut AudioBusBuffers) -> crate::audio_block::OutputBus<'a> {
    let pointers: &'a mut [*mut f32] = if bus.num_channels > 0 && !bus.channel_buffers.is_null() {
        // SAFETY: the caller guarantees `num_channels` plane pointers are valid and exclusive.
        unsafe { std::slice::from_raw_parts_mut(bus.channel_buffers, bus.num_channels as usize) }
    } else {
        &mut []
    };
    crate::audio_block::OutputBus::new(pointers, &mut bus.silence_flags)
}
/// Clears outputs only after full validation (a failed/stopped playback renderer still clears).
/// # Safety
/// As `validate`: non-null output planes hold at least `num_samples` writable frames.
pub unsafe fn clear_outputs(data: *mut ProcessData) -> Result<(), BufferError> {
    unsafe {
        validate(data)?;
    }
    // SAFETY: `validate` confirmed `data` is a valid struct owned by this callback.
    let data = unsafe { &mut *data };
    // `AudioBlock::clear_output` is the single implementation.
    let Some(mut block) = (unsafe { block_from_vst3(data) }) else {
        return Ok(());
    };
    block.clear_output();
    Ok(())
}

/// The "all channels silent" mask of `silence_flags` (a function: `(1u64 << 64)` overflows).
pub(crate) fn silence_mask(declared: usize) -> u64 {
    let bits = declared.min(64);
    if bits >= 64 {
        u64::MAX
    } else {
        (1_u64 << bits) - 1
    }
}

/// Degraded silence for `kSample64`: zeroes the output at the host-declared sample width and
/// returns true; false when the problem is not the sample width (see the design notes).
///
/// # Safety
/// `data` is an SDK struct owned by this callback; non-null planes hold `num_samples` samples
/// of the declared width.
pub unsafe fn silence_unsupported_sample_size(data: *mut ProcessData) -> bool {
    if data.is_null() {
        return false;
    }
    // SAFETY: the caller provides an SDK struct owned exclusively by this callback.
    let data = unsafe { &*data };
    if data.symbolic_sample_size == 0 || data.num_samples < 0 || data.num_outputs < 0 {
        return false;
    }
    if data.num_samples == 0 || data.num_outputs == 0 {
        return true;
    }
    // Only kSample64 (1) is handled; other unknown widths are the caller's failure.
    if data.symbolic_sample_size != 1 || data.outputs.is_null() {
        return false;
    }
    for bus in 0..data.num_outputs as usize {
        // SAFETY: the host declares `num_outputs` bus structs; the pointer array is indexable.
        let output = unsafe { &mut *data.outputs.add(bus) };
        if output.num_channels < 0 || (output.num_channels > 0 && output.channel_buffers.is_null())
        {
            return false;
        }
        for channel in 0..output.num_channels as usize {
            // SAFETY: the host declares `num_channels` plane pointers.
            let plane = unsafe { *output.channel_buffers.add(channel) };
            if !plane.is_null() {
                // SAFETY: a non-null plane holds at least `num_samples` f64 samples (8 bytes).
                unsafe {
                    std::ptr::write_bytes(plane as *mut u8, 0, data.num_samples as usize * 8)
                };
            }
        }
        output.silence_flags = silence_mask(output.num_channels as usize);
    }
    true
}

/// Builds the capture view from the input bus. `silence_flags` is deliberately ignored (see the
/// design notes). `playing` is the `kPlaying` bit of `ProcessContext::state`, packed here with
/// position, rate and samples of the same block.
///
/// # Safety
/// As [`validate`]: `data` points to a valid SDK struct owned by this callback and every
/// non-null input plane holds at least `num_samples` readable frames. The returned slices are
/// valid only during this callback; never store them or take them out.
pub(crate) unsafe fn capture_view<'a>(
    data: *const ProcessData,
    start: i64,
    sample_rate: f64,
    playing: bool,
) -> hifishifter_capture::recorder::InputBlock<'a> {
    // SAFETY: the caller guarantees `data` is readable during this call.
    let data = unsafe { &*data };
    let frames = data.num_samples.max(0) as usize;
    let mut planes: [Option<&'a [f32]>; 2] = [None, None];
    if frames > 0 && data.num_inputs > 0 && !data.inputs.is_null() {
        // SAFETY: `validate` confirmed the only input bus is non-null.
        let bus = unsafe { &*data.inputs };
        if !bus.channel_buffers.is_null() {
            // First two channels only: the internal snapshot is always stereo; multichannel
            // needs an explicit downmix policy, a product decision.
            for channel in 0..(bus.num_channels.max(0) as usize).min(2) {
                // SAFETY: channel < min(num_channels, 2) <= the declared count; the host
                // provides the pointer.
                let plane = unsafe { *bus.channel_buffers.add(channel) };
                // The only "no input" case is a null plane (an SDK-allowed inactive channel).
                if plane.is_null() {
                    continue;
                }
                // SAFETY: the host declares the plane holds at least `num_samples` frames.
                planes[channel] = Some(unsafe { std::slice::from_raw_parts(plane, frames) });
            }
        }
    }
    hifishifter_capture::recorder::InputBlock {
        start,
        frames,
        sample_rate,
        planes,
        playing,
    }
}

/// The full layout list of the hand-written ABI structs (`type.field` / `type.size` /
/// `type.align` to bytes): the single source of the cross-platform layout baseline (MSVC
/// oracle on Windows x86_64, the committed JSON baseline elsewhere). The structs hold no C
/// `long`, so one baseline serves 64-bit LP64/LLP64.
#[cfg(test)]
fn abi_layout_entries() -> Vec<(&'static str, usize)> {
    use crate::audio_abi::ProcessSetup;
    use std::mem::{align_of, offset_of, size_of};

    macro_rules! kind {
        ($ty:ty) => {{
            vec![
                (concat!(stringify!($ty), ".size"), size_of::<$ty>()),
                (concat!(stringify!($ty), ".align"), align_of::<$ty>()),
            ]
        }};
    }
    macro_rules! field {
        ($ty:ty, $rust:ident, $native:ident) => {
            (
                concat!(stringify!($ty), ".", stringify!($native)),
                offset_of!($ty, $rust),
            )
        };
    }
    let mut entries: Vec<(&'static str, usize)> = Vec::new();
    entries.extend(kind!(ProcessSetup));
    entries.push(field!(ProcessSetup, process_mode, processMode));
    entries.push(field!(
        ProcessSetup,
        symbolic_sample_size,
        symbolicSampleSize
    ));
    entries.push(field!(
        ProcessSetup,
        max_samples_per_block,
        maxSamplesPerBlock
    ));
    entries.push(field!(ProcessSetup, sample_rate, sampleRate));
    entries.extend(kind!(AudioBusBuffers));
    entries.push(field!(AudioBusBuffers, num_channels, numChannels));
    entries.push(field!(AudioBusBuffers, silence_flags, silenceFlags));
    entries.push(field!(AudioBusBuffers, channel_buffers, channelBuffers32));
    entries.push(field!(AudioBusBuffers, channel_buffers, channelBuffers64));
    entries.extend(kind!(ProcessData));
    entries.push(field!(ProcessData, process_mode, processMode));
    entries.push(field!(
        ProcessData,
        symbolic_sample_size,
        symbolicSampleSize
    ));
    entries.push(field!(ProcessData, num_samples, numSamples));
    entries.push(field!(ProcessData, num_inputs, numInputs));
    entries.push(field!(ProcessData, num_outputs, numOutputs));
    entries.push(field!(ProcessData, inputs, inputs));
    entries.push(field!(ProcessData, outputs, outputs));
    entries.push(field!(
        ProcessData,
        input_parameter_changes,
        inputParameterChanges
    ));
    entries.push(field!(
        ProcessData,
        output_parameter_changes,
        outputParameterChanges
    ));
    entries.push(field!(ProcessData, input_events, inputEvents));
    entries.push(field!(ProcessData, output_events, outputEvents));
    entries.push(field!(ProcessData, process_context, processContext));
    entries.extend(kind!(ProcessContext));
    entries.push(field!(ProcessContext, state, state));
    entries.push(field!(ProcessContext, sample_rate, sampleRate));
    entries.push(field!(
        ProcessContext,
        project_time_samples,
        projectTimeSamples
    ));
    entries.push(field!(ProcessContext, system_time, systemTime));
    entries.push(field!(
        ProcessContext,
        continuous_time_samples,
        continousTimeSamples
    ));
    entries.push(field!(ProcessContext, project_time_music, projectTimeMusic));
    entries.push(field!(ProcessContext, bar_position_music, barPositionMusic));
    entries.push(field!(ProcessContext, cycle_start_music, cycleStartMusic));
    entries.push(field!(ProcessContext, cycle_end_music, cycleEndMusic));
    entries.push(field!(ProcessContext, tempo, tempo));
    entries.push(field!(ProcessContext, time_sig_numerator, timeSigNumerator));
    entries.push(field!(
        ProcessContext,
        time_sig_denominator,
        timeSigDenominator
    ));
    entries.push(field!(ProcessContext, chord, chord));
    entries.push(field!(
        ProcessContext,
        smpte_offset_subframes,
        smpteOffsetSubframes
    ));
    entries.push(field!(ProcessContext, frame_rate, frameRate));
    entries.push(field!(
        ProcessContext,
        samples_to_next_clock,
        samplesToNextClock
    ));
    entries.extend(kind!(Chord));
    entries.push(field!(Chord, key_note, keyNote));
    entries.push(field!(Chord, root_note, rootNote));
    entries.push(field!(Chord, chord_mask, chordMask));
    entries.extend(kind!(FrameRate));
    entries.push(field!(FrameRate, frames_per_second, framesPerSecond));
    entries.push(field!(FrameRate, flags, flags));
    entries
}

/// Cross-platform layout gate: on any 64-bit target every field offset must match the
/// committed baseline (the MSVC oracle runs only on Windows x86_64).
#[cfg(test)]
mod abi_baseline {
    use super::abi_layout_entries;

    fn baseline() -> serde_json::Value {
        serde_json::from_str(include_str!("../tests/fixtures/abi-layout.json"))
            .expect("committed ABI layout baseline must be valid JSON")
    }

    #[test]
    fn the_hand_written_abi_layout_matches_the_committed_baseline() {
        // 32-bit targets have another pointer width and layout; only 64-bit is guarded.
        if std::mem::size_of::<usize>() != 8 {
            return;
        }
        let baseline = baseline();
        for (name, value) in abi_layout_entries() {
            let expected = baseline[name]
                .as_u64()
                .unwrap_or_else(|| panic!("baseline is missing ABI entry {name}"));
            assert_eq!(
                expected as usize, value,
                "ABI {name} drifted from the committed baseline; if the change is \
                 intentional, re-verify against the MSVC oracle and update \
                 tests/fixtures/abi-layout.json"
            );
        }
    }

    /// One-off helper that writes the baseline file (needs `HFS_WRITE_ABI_BASELINE=1`).
    #[test]
    fn write_abi_baseline_when_requested() {
        if std::env::var_os("HFS_WRITE_ABI_BASELINE").is_none() {
            return;
        }
        let mut map = serde_json::Map::new();
        for (name, value) in abi_layout_entries() {
            map.insert(name.to_string(), serde_json::json!(value));
        }
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/abi-layout.json"
        );
        std::fs::write(path, serde_json::to_string_pretty(&map).unwrap() + "\n").unwrap();
    }
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64"))]
mod layout_tests {
    use super::*;
    use crate::audio_abi::ProcessSetup;
    use std::mem::{align_of, offset_of, size_of};
    use std::path::PathBuf;
    use std::process::Command;

    /// What the oracle needs that a plain test shell lacks, and how to get it. A hard failure,
    /// not a skip, when the environment is incomplete (a silent skip is a gate that never ran).
    const ORACLE_ENV_HELP: &str = "\
the native ABI oracle needs the MSVC toolchain and the pinned VST3 SDK:
  cl.exe on PATH    <-  . ./scripts/env/msvc-env.ps1
  ARA_VST3_SDK_DIR  <-  . ./scripts/env/sdk-env.ps1; Set-SdkEnvironment
then, from the repo root in PowerShell:
  cargo test --manifest-path backend/Cargo.toml -p hifishifter-plugin --lib
CI sets both before running the tests.";

    /// The native SDK compiler is the layout oracle; any offset/alignment drift must fail.
    #[test]
    fn rust_audio_layout_matches_the_locked_native_sdk() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let scratch = manifest.join("../../.build-tmp/vst3-layout");
        std::fs::create_dir_all(&scratch).unwrap();
        let sdk =
            std::env::var_os("ARA_VST3_SDK_DIR").unwrap_or_else(|| panic!("{}", ORACLE_ENV_HELP));
        let exe = scratch.join("vst3-layout.exe");
        let compile = Command::new("cl.exe")
            .current_dir(&scratch)
            .args(["/nologo", "/std:c++17", "/EHsc", "/utf-8"])
            .arg(format!("/I{}", PathBuf::from(sdk).display()))
            .arg(format!("/Fo{}", scratch.join("vst3-layout.obj").display()))
            .arg(format!("/Fe{}", exe.display()))
            .arg(manifest.join("tests/vst3_layout.cpp"))
            .output()
            .unwrap_or_else(|e| panic!("{}\n\nspawning cl.exe failed: {}", ORACLE_ENV_HELP, e));
        assert!(
            compile.status.success(),
            "native ABI oracle compile failed: {:?}\n\n{}",
            compile,
            ORACLE_ENV_HELP
        );
        let native = Command::new(exe).output().unwrap();
        assert!(
            native.status.success(),
            "native ABI oracle failed: {native:?}"
        );
        let layout: serde_json::Value = serde_json::from_slice(&native.stdout).unwrap();
        macro_rules! check {
            ($name:expr, $value:expr) => {
                assert_eq!(
                    layout[$name].as_u64().unwrap(),
                    $value as u64,
                    "ABI {}",
                    $name
                );
            };
        }
        macro_rules! kind {
            ($ty:ty) => {
                check!(concat!(stringify!($ty), ".size"), size_of::<$ty>());
                check!(concat!(stringify!($ty), ".align"), align_of::<$ty>());
            };
        }
        macro_rules! field {
            ($ty:ty, $rust:ident, $native:ident) => {
                check!(
                    concat!(stringify!($ty), ".", stringify!($native)),
                    offset_of!($ty, $rust)
                );
            };
        }
        kind!(ProcessSetup);
        field!(ProcessSetup, process_mode, processMode);
        field!(ProcessSetup, symbolic_sample_size, symbolicSampleSize);
        field!(ProcessSetup, max_samples_per_block, maxSamplesPerBlock);
        field!(ProcessSetup, sample_rate, sampleRate);
        kind!(AudioBusBuffers);
        field!(AudioBusBuffers, num_channels, numChannels);
        field!(AudioBusBuffers, silence_flags, silenceFlags);
        field!(AudioBusBuffers, channel_buffers, channelBuffers32);
        field!(AudioBusBuffers, channel_buffers, channelBuffers64);
        kind!(ProcessData);
        field!(ProcessData, process_mode, processMode);
        field!(ProcessData, symbolic_sample_size, symbolicSampleSize);
        field!(ProcessData, num_samples, numSamples);
        field!(ProcessData, num_inputs, numInputs);
        field!(ProcessData, num_outputs, numOutputs);
        field!(ProcessData, inputs, inputs);
        field!(ProcessData, outputs, outputs);
        field!(ProcessData, input_parameter_changes, inputParameterChanges);
        field!(
            ProcessData,
            output_parameter_changes,
            outputParameterChanges
        );
        field!(ProcessData, input_events, inputEvents);
        field!(ProcessData, output_events, outputEvents);
        field!(ProcessData, process_context, processContext);
        kind!(ProcessContext);
        field!(ProcessContext, state, state);
        field!(ProcessContext, sample_rate, sampleRate);
        field!(ProcessContext, project_time_samples, projectTimeSamples);
        field!(ProcessContext, system_time, systemTime);
        field!(
            ProcessContext,
            continuous_time_samples,
            continousTimeSamples
        );
        field!(ProcessContext, project_time_music, projectTimeMusic);
        field!(ProcessContext, bar_position_music, barPositionMusic);
        field!(ProcessContext, cycle_start_music, cycleStartMusic);
        field!(ProcessContext, cycle_end_music, cycleEndMusic);
        field!(ProcessContext, tempo, tempo);
        field!(ProcessContext, time_sig_numerator, timeSigNumerator);
        field!(ProcessContext, time_sig_denominator, timeSigDenominator);
        field!(ProcessContext, chord, chord);
        field!(ProcessContext, smpte_offset_subframes, smpteOffsetSubframes);
        field!(ProcessContext, frame_rate, frameRate);
        field!(ProcessContext, samples_to_next_clock, samplesToNextClock);
        kind!(Chord);
        field!(Chord, key_note, keyNote);
        field!(Chord, root_note, rootNote);
        field!(Chord, chord_mask, chordMask);
        kind!(FrameRate);
        field!(FrameRate, frames_per_second, framesPerSecond);
        field!(FrameRate, flags, flags);
    }
}
