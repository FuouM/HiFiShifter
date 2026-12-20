//! Adaptation of CLAP buffers to the neutral `AudioBlock`: always read, always fill the whole
//! output; only F32 is processed, and in-place processing reads before it writes.
//!
//! Design notes: docs/backend/hifishifter-clap/audio.md

use crate::abi::{clap_process_t, transport_flags, CLAP_RENDER_OFFLINE, CLAP_SECTIME_FACTOR};
use hifishifter_plugin::audio_block::{AudioBlock, InputBus, OutputBus};
use hifishifter_plugin::block_context::BlockContext;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Audio time state of one CLAP instance (per instance, never a process-level static: two
/// instances in one host process may run at different rates and render modes).
#[derive(Debug, Default)]
pub struct AudioState {
    /// Sample rate declared at activation (bit pattern of Hz); 0 = not activated yet.
    sample_rate: AtomicU64,
    /// Whether the current mode given by `clap_plugin_render::set` is offline.
    offline_render: AtomicBool,
    // Only the two items unique to this struct live here; "what the host gave" is observed by
    // the capture store (`CaptureStore::status`).
}

impl AudioState {
    /// Records the sample rate of an activation.
    pub fn set_sample_rate(&self, rate: f64) {
        self.sample_rate.store(rate.to_bits(), Ordering::Release);
    }

    /// This instance's sample rate; 0 when not activated (the shared layer then treats the block
    /// as having no valid sample rate).
    pub fn sample_rate(&self) -> f64 {
        f64::from_bits(self.sample_rate.load(Ordering::Acquire))
    }

    /// Records a render mode; only `CLAP_RENDER_OFFLINE` counts as offline evidence. An undefined
    /// mode returns `false` and leaves the state unchanged.
    pub fn set_render_mode(&self, mode: i32) -> bool {
        if mode != crate::abi::CLAP_RENDER_REALTIME && mode != CLAP_RENDER_OFFLINE {
            return false;
        }
        self.offline_render
            .store(mode == CLAP_RENDER_OFFLINE, Ordering::Release);
        true
    }

    /// Whether the current render mode is offline (the only source for the shared capture path).
    pub fn is_offline(&self) -> bool {
        self.offline_render.load(Ordering::Acquire)
    }

    /// Translates the CLAP time readings into the shared `BlockContext`; a null transport or one
    /// without a position axis is `None`, never "project frame 0".
    pub fn block_context(&self, process: &clap_process_t) -> Option<BlockContext> {
        // SAFETY: `process` is given by the host for this callback; the transport pointer is
        // null or points at a `clap_event_transport_t` valid during the callback.
        let transport = unsafe { process.transport.as_ref() }?;
        let sample_rate = self.sample_rate();
        let flags = transport.flags;
        let has_beats = flags & transport_flags::HAS_BEATS_TIMELINE != 0;
        let has_tempo = flags & transport_flags::HAS_TEMPO != 0;
        let has_time_signature = flags & transport_flags::HAS_TIME_SIGNATURE != 0;
        let beats = |value: i64| value as f64 / crate::abi::CLAP_BEATTIME_FACTOR;
        // Both position axes absent => no time facts, the same `None` path as a null transport.
        let position = transport_position(transport, sample_rate)?;
        Some(BlockContext {
            sample_rate,
            project_time_samples: position,
            playing: flags & transport_flags::IS_PLAYING != 0,
            recording: flags & transport_flags::IS_RECORDING != 0,
            // Always None: `steady_time` is a callback counter, not a project position.
            continuous: None,
            music: has_beats.then(|| beats(transport.song_pos_beats)),
            tempo: (has_tempo && transport.tempo.is_finite() && transport.tempo > 0.0)
                .then_some(transport.tempo),
            // Always None: CLAP has no system-time field (see `BlockContext::system_time`).
            system_time: None,
            time_signature: (has_time_signature
                && transport.tsig_num > 0
                && transport.tsig_denom > 0)
                .then_some((
                    i32::from(transport.tsig_num),
                    i32::from(transport.tsig_denom),
                )),
            // Loop validity looks at the beat axis; running state is `IS_LOOP_ACTIVE`.
            cycle_valid: has_beats,
            cycle_active: flags & transport_flags::IS_LOOP_ACTIVE != 0,
            cycle_start_music: if has_beats {
                beats(transport.loop_start_beats)
            } else {
                0.0
            },
            cycle_end_music: if has_beats {
                beats(transport.loop_end_beats)
            } else {
                0.0
            },
        })
    }
}

/// Sample width of this block: 0 = 32-bit float, non-zero = unreadable width. Decided by the
/// output (`data32` null with `data64` non-null means 64-bit), like VST3's `symbolic_sample_size`.
pub fn sample_precision(process: &clap_process_t) -> i32 {
    if process.audio_outputs_count == 0 || process.audio_outputs.is_null() {
        return 0;
    }
    // SAFETY: the host declared audio_outputs_count buses; the first is valid during the callback.
    let output = unsafe { &*process.audio_outputs };
    if output.data32.is_null() && !output.data64.is_null() {
        1
    } else {
        0
    }
}

/// Zeroes the output planes (both widths: an unsupported bus shape may leave both pointers
/// non-null) so the host gets definite silence instead of an error.
///
/// # Safety
/// `process` must be the valid record given by the host in this callback; non-null planes must
/// hold at least `frames_count` writable frames.
pub unsafe fn silence_outputs(process: &clap_process_t) -> bool {
    let frames = process.frames_count as usize;
    if process.audio_outputs_count == 0 || process.audio_outputs.is_null() {
        return false;
    }
    // SAFETY: the host declared audio_outputs_count buses, all valid during the callback.
    let outputs = unsafe {
        std::slice::from_raw_parts(process.audio_outputs, process.audio_outputs_count as usize)
    };
    let mut cleared = false;
    for output in outputs {
        for channel in 0..output.channel_count as usize {
            // SAFETY: a non-null pointer array holds at least channel_count valid pointers (CLAP
            // contract).
            let f32_plane = unsafe {
                if output.data32.is_null() {
                    std::ptr::null_mut()
                } else {
                    *output.data32.add(channel)
                }
            };
            let f64_plane = unsafe {
                if output.data64.is_null() {
                    std::ptr::null_mut()
                } else {
                    *output.data64.add(channel)
                }
            };
            if !f32_plane.is_null() {
                // SAFETY: a non-null plane holds at least `frames` writable frames.
                unsafe { std::slice::from_raw_parts_mut(f32_plane, frames) }.fill(0.0);
                cleared = true;
            }
            if !f64_plane.is_null() {
                // SAFETY: as above.
                unsafe { std::slice::from_raw_parts_mut(f64_plane, frames) }.fill(0.0);
                cleared = true;
            }
        }
    }
    cleared
}

/// Whether the output bus shape of this block is the declared one (`0` = no output, `1` = a
/// single stereo output). VST3's `audio_abi::validate` answers `UnsupportedFormat` for the same
/// shape; both formats must reach the same conclusion.
pub fn output_layout_supported(process: &clap_process_t) -> bool {
    process.audio_outputs_count <= 1
}
/// Translates the CLAP `process` data into the shared neutral block. A block is returned even
/// without writable output (zero-channel view) so capture observation still happens; in-place is
/// detected by comparing plane pointers per channel.
///
/// # Safety
/// `process` must be the valid record given by the host in this callback; non-null planes must
/// hold at least `frames_count` frames.
pub unsafe fn block_from_clap<'a>(
    process: &'a clap_process_t,
    mode: i32,
    silence: &'a mut u64,
) -> AudioBlock<'a> {
    let frames = process.frames_count as usize;
    let input = if process.audio_inputs_count > 0 && !process.audio_inputs.is_null() {
        // SAFETY: the host declared audio_inputs_count buses; the first is valid during the
        // callback.
        let bus = unsafe { &*process.audio_inputs };
        unsafe { InputBus::new(bus.data32, bus.channel_count as usize) }
    } else {
        InputBus::empty()
    };
    let (pointers, in_place) =
        if process.audio_outputs_count > 0 && !process.audio_outputs.is_null() {
            // SAFETY: as above.
            let bus = unsafe { &*process.audio_outputs };
            let pointers: &'a mut [*mut f32] = if bus.channel_count > 0 && !bus.data32.is_null() {
                // SAFETY: the host declared channel_count plane pointers, valid in the callback.
                unsafe { std::slice::from_raw_parts_mut(bus.data32, bus.channel_count as usize) }
            } else {
                &mut []
            };
            let shared = if process.audio_inputs_count > 0 && !process.audio_inputs.is_null() {
                // SAFETY: as above.
                let inputs = unsafe { &*process.audio_inputs };
                let count = (inputs.channel_count as usize).min(bus.channel_count as usize);
                (0..count).any(|channel| {
                    // SAFETY: channel < min(both channel counts); both sides declared the pointer.
                    let source = unsafe { *inputs.data32.add(channel) };
                    let target = unsafe { *bus.data32.add(channel) };
                    !source.is_null() && source == target
                })
            } else {
                false
            };
            (pointers, shared)
        } else {
            (&mut [][..], false)
        };
    AudioBlock {
        frames,
        mode,
        input,
        output: OutputBus::new(pointers, silence),
        in_place,
    }
}
/// Validates and passes one audio block through. Returns `false` when the host layout is illegal
/// (the output must be discarded). Only translation + `AudioBlock::pass_through`; real playback
/// goes through `ExtensionOwner::process_audio`.
///
/// # Safety
/// `process` must come from a valid host `clap_process_t` whose buffers are valid for the call.
pub unsafe fn process_block(process: &clap_process_t) -> bool {
    let frames = process.frames_count as usize;
    if frames == 0 {
        return true;
    }
    // F64 is not processed: zero the output but still return success (same as VST3 kSample64).
    // Decide by width, not by the return value of `silence_outputs`, which also serves "bus shape
    // unsupported" and would silence a normal 32-bit block.
    if sample_precision(process) != 0 {
        unsafe { silence_outputs(process) };
        return true;
    }
    let mut silence = 0_u64;
    // SAFETY: guaranteed by this function's calling contract.
    let mut block = unsafe { block_from_clap(process, 0, &mut silence) };
    // SAFETY: as above.
    unsafe { block.pass_through() }.is_ok()
}
#[cfg(test)]
mod tests {
    include!("audio/tests.rs");
}

/// Derives the project position (sample frames) from the CLAP transport; both timelines are
/// accepted, `None` when neither exists. The **only** host-time to project-frame conversion,
/// shared by the capture and ARA forms.
pub fn transport_position(
    transport: &crate::abi::clap_event_transport_t,
    sample_rate: f64,
) -> Option<i64> {
    let has_seconds = transport.flags & crate::abi::transport_flags::HAS_SECONDS_TIMELINE != 0;
    let has_beats = transport.flags & crate::abi::transport_flags::HAS_BEATS_TIMELINE != 0;
    let has_tempo = transport.flags & crate::abi::transport_flags::HAS_TEMPO != 0;
    let seconds = transport.song_pos_seconds as f64 / CLAP_SECTIME_FACTOR;
    let beats = transport.song_pos_beats as f64 / crate::abi::CLAP_BEATTIME_FACTOR;
    if has_seconds && seconds.is_finite() && seconds >= 0.0 {
        Some((seconds * sample_rate).round() as i64)
    } else if has_beats && has_tempo && beats.is_finite() && beats >= 0.0 && transport.tempo > 0.0 {
        Some((beats * 60.0 / transport.tempo * sample_rate).round() as i64)
    } else {
        None
    }
}
