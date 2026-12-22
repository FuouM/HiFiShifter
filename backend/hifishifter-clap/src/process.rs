//! Semantics of the CLAP audio callback: one block of host audio goes into the shared render
//! path (`ExtensionOwner::process_audio`); the shell only translates buffers and transport.
//!
//! Design notes: docs/backend/hifishifter-clap/process.md

use crate::abi::clap_process_t;
use hifishifter_plugin::render::extension::RenderOutcome;

/// Processes one block of host audio and returns the outcome of the shared path. The precision
/// is decided first so an unsupported width is accounted for before it is silenced.
///
/// # Safety
/// `plugin` and `process` must be live records passed by the host per the CLAP contract, and the
/// input planes of `process` must have at least `frames_count` readable frames.
pub unsafe fn process_audio(
    plugin: *const crate::abi::clap_plugin_t,
    process: *const clap_process_t,
) -> RenderOutcome {
    if plugin.is_null() || process.is_null() {
        return RenderOutcome::Invalid;
    }
    // SAFETY: guaranteed by the caller.
    let Some(instance) = (unsafe { crate::instance(plugin) }) else {
        return RenderOutcome::Invalid;
    };
    let process = unsafe { &*process };
    let precision = crate::audio::sample_precision(process);
    if precision != 0 {
        instance.owner.begin_process_block(precision);
        // SAFETY: a valid record given by the host in this callback; non-null planes hold at least
        // `frames` frames.
        unsafe { crate::audio::silence_outputs(process) };
        return RenderOutcome::Done;
    }
    // Multi-bus layouts are refused (see `audio::output_layout_supported`): VST3 answers
    // `UnsupportedFormat` for the same shape.
    if !crate::audio::output_layout_supported(process) {
        // SAFETY: as above.
        unsafe { crate::audio::silence_outputs(process) };
        return RenderOutcome::Unsupported;
    }
    // Process mode: CLAP's only authoritative source is the offline render mode (see
    // `AudioState::is_offline`).
    let mode = if instance.audio.is_offline() { 2 } else { 0 };
    let mut silence = 0_u64;
    // SAFETY: a valid record given by the host in this callback; non-null planes hold at least
    // frames_count frames.
    let mut block = unsafe { crate::audio::block_from_clap(process, mode, &mut silence) };
    // SAFETY: the same host buffer as block_from_clap, used only within this callback.
    unsafe {
        instance
            .owner
            .process_audio(&mut block, instance.audio.block_context(process), precision)
    }
}
