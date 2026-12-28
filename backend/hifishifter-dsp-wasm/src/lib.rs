//! A C ABI over the kernel's DSP, for the TypeScript backend.
//!
//! # Calling convention
//!
//! The host (TS) owns no Rust memory directly. It asks for a buffer with [`hfs_alloc`],
//! copies its input in, calls a DSP entry point and reads the result:
//!
//! - Entry points return a pointer to an `f32` array, or null on failure.
//! - [`hfs_result_len`] gives the length (in `f32` elements) of the last result.
//! - On failure, [`hfs_error_ptr`] / [`hfs_error_len`] give a UTF-8 message.
//! - The host frees every buffer it allocated and every result with [`hfs_free_f32`].
//!
//! Why not wasm-bindgen: the module is built for `wasm32-wasip1` (the C++ parts of the
//! kernel need a libc++), and a plain C ABI loads the same way under Node's `node:wasi`,
//! a browser WASI shim and a webview.
//!
//! The module is single-threaded: results and errors live in one slot each, overwritten
//! by the next call.
//!
//! The mixdown ([`hfs_mixdown`]) reads decoded audio that the host stored before, as samples
//! with [`hfs_source_set`] or as a media file with [`hfs_source_decode`]. That call and
//! [`hfs_export`], which writes the mix as an audio file, are the only ones that touch files:
//! the TS host has a folder in memory for them.
//!
//! The neural models (FCPE pitch detection and the NSF-HiFiGAN vocoder) run in the host. It says
//! which it has with [`hfs_model_enable`]. After a [`hfs_mixdown`], [`hfs_export`] or
//! [`hfs_analyze`] with a [`hfs_model_requests`] above 0 the result is a placeholder: run the
//! requests, hand every output in with [`hfs_model_output`] and make the same call again, until
//! nothing is requested. [`hfs_model_reset`] then frees the outputs.
//!
//! On wasm the host provides one function, `hifishifter.progress(fraction)`, called during an
//! export.

mod analysis;
mod mixdown;
mod models;

pub use analysis::analyze;
pub use mixdown::{export, mixdown, MixdownRequest, SourceStore};

use hifishifter_kernel::encode::OutputSpec;
use hifishifter_kernel::mixdown::ProgressCallback;
use hifishifter_kernel::renderer::world::WorldRenderer;
use hifishifter_kernel::renderer::{RenderContext, Renderer};
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    static LAST_LEN: RefCell<usize> = const { RefCell::new(0) };
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
    static LAST_UNPITCHED: RefCell<u32> = const { RefCell::new(0) };
    static LAST_LEVEL_FRAMES: RefCell<usize> = const { RefCell::new(0) };
    static LAST_TEXT: RefCell<String> = const { RefCell::new(String::new()) };
    static OUTPUTS: RefCell<models::Outputs> = RefCell::new(models::Outputs::default());
    static SOURCES: RefCell<SourceStore> = RefCell::new(SourceStore::default());
}

/// ABI version. Bump when an exported signature changes; the TS loader checks it.
pub const ABI_VERSION: u32 = 3;

#[no_mangle]
pub extern "C" fn hfs_abi_version() -> u32 {
    ABI_VERSION
}

/// Allocates `len` zeroed `f32` values and returns the pointer (never null for `len > 0`).
#[no_mangle]
pub extern "C" fn hfs_alloc_f32(len: usize) -> *mut f32 {
    into_raw(vec![0.0f32; len])
}

/// Frees a buffer from [`hfs_alloc_f32`] or a result of an entry point.
///
/// # Safety
/// `ptr` must come from this module with exactly `len` elements, and be freed once.
#[no_mangle]
pub unsafe extern "C" fn hfs_free_f32(ptr: *mut f32, len: usize) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: `into_raw` leaked a boxed slice of exactly `len` elements at `ptr`.
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
}

/// Allocates `len` zeroed bytes (UTF-8 arguments) and returns the pointer.
#[no_mangle]
pub extern "C" fn hfs_alloc_u8(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()) as *mut u8
}

/// Frees a buffer from [`hfs_alloc_u8`].
///
/// # Safety
/// `ptr` must come from [`hfs_alloc_u8`] with exactly `len` bytes, and be freed once.
#[no_mangle]
pub unsafe extern "C" fn hfs_free_u8(ptr: *mut u8, len: usize) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: `hfs_alloc_u8` leaked a boxed slice of exactly `len` bytes at `ptr`.
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
}

/// Length (in `f32` elements) of the last successful result.
#[no_mangle]
pub extern "C" fn hfs_result_len() -> usize {
    LAST_LEN.with(|len| *len.borrow())
}

/// Pointer to the last error message (UTF-8, not NUL-terminated).
#[no_mangle]
pub extern "C" fn hfs_error_ptr() -> *const u8 {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

/// Byte length of the last error message.
#[no_mangle]
pub extern "C" fn hfs_error_len() -> usize {
    LAST_ERROR.with(|e| e.borrow().len())
}

/// WORLD Harvest f0 in Hz per frame (0 = unvoiced), as the CLAP shell's ONNX-free path.
///
/// # Safety
/// `samples` must point to `len` readable `f32` values.
#[no_mangle]
pub unsafe extern "C" fn hfs_world_f0(
    samples: *const f32,
    len: usize,
    sample_rate: u32,
    frame_period_ms: f64,
) -> *mut f32 {
    // SAFETY: the caller guarantees `len` readable values at `samples`.
    let input = unsafe { input_slice(samples, len) };
    finish(Ok(world_f0(input, sample_rate, frame_period_ms)))
}

/// Offline Signalsmith time stretch of interleaved PCM (1 or 2 channels).
///
/// # Safety
/// `samples` must point to `len` readable `f32` values.
#[no_mangle]
pub unsafe extern "C" fn hfs_stretch_offline(
    samples: *const f32,
    len: usize,
    channels: u32,
    sample_rate: u32,
    time_ratio: f64,
) -> *mut f32 {
    // SAFETY: the caller guarantees `len` readable values at `samples`.
    let input = unsafe { input_slice(samples, len) };
    finish(stretch_offline(
        input,
        channels as usize,
        sample_rate,
        time_ratio,
    ))
}

/// WORLD pitch shift of one mono segment, as the WORLD renderer does it.
///
/// `source_midi` and `target_midi` hold `frames` absolute pitches, one every
/// `frame_period_ms` from the first sample. A source of 0 marks an unpitched frame: its
/// samples come back unchanged. A target of 0 keeps the source pitch. The renderer limits the
/// shift to 24 semitones and the level to full scale. The result has `len` samples.
///
/// # Safety
/// `samples` must point to `len` readable `f32` values, `source_midi` and `target_midi` to
/// `frames` values each.
#[no_mangle]
pub unsafe extern "C" fn hfs_world_shift(
    samples: *const f32,
    len: usize,
    sample_rate: u32,
    frame_period_ms: f64,
    source_midi: *const f32,
    target_midi: *const f32,
    frames: usize,
) -> *mut f32 {
    // SAFETY: the caller guarantees the lengths of all three arrays.
    let (input, source, target) = unsafe {
        (
            input_slice(samples, len),
            input_slice(source_midi, frames),
            input_slice(target_midi, frames),
        )
    };
    finish(world_shift(
        input,
        sample_rate,
        frame_period_ms,
        source,
        target,
    ))
}

/// Stores the decoded audio of one source under `id` (a clip's `source_path`), replacing an
/// earlier one. Returns 1, or 0 with an error message.
///
/// # Safety
/// `id` must point to `id_len` readable bytes and `samples` to `len` readable `f32` values.
#[no_mangle]
pub unsafe extern "C" fn hfs_source_set(
    id: *const u8,
    id_len: usize,
    sample_rate: u32,
    channels: u32,
    samples: *const f32,
    len: usize,
) -> u32 {
    // SAFETY: the caller guarantees both lengths.
    let (id, input) = unsafe { (input_text(id, id_len), input_slice(samples, len)) };
    let stored = id.and_then(|id| {
        SOURCES.with(|store| {
            store
                .borrow_mut()
                .set(id, sample_rate, channels, input.to_vec())
        })
    });
    status(stored)
}

/// Decodes the media file at `path` with the kernel's decoder and stores its first audio track
/// under `id`, as [`hfs_source_set`] does. Returns 1, or 0 with an error message.
///
/// AAC and Opus need C libraries that are not in the wasm module.
///
/// # Safety
/// `id` and `path` must point to `id_len` and `path_len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn hfs_source_decode(
    id: *const u8,
    id_len: usize,
    path: *const u8,
    path_len: usize,
) -> u32 {
    // SAFETY: the caller guarantees both lengths.
    let (id, path) = unsafe { (input_text(id, id_len), input_text(path, path_len)) };
    let stored = id.and_then(|id| {
        let (rate, channels, samples) =
            hifishifter_kernel::audio_utils::decode_audio_f32_interleaved(path?.as_ref())?;
        SOURCES.with(|store| {
            store
                .borrow_mut()
                .set(id, rate, u32::from(channels), samples)
        })
    });
    status(stored)
}

/// Drops the audio stored under `id`. Returns 1 when there was one.
///
/// # Safety
/// `id` must point to `id_len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn hfs_source_remove(id: *const u8, id_len: usize) -> u32 {
    // SAFETY: the caller guarantees `id_len` readable bytes at `id`.
    let id = unsafe { input_text(id, id_len) };
    id.map_or(0, |id| {
        SOURCES.with(|store| u32::from(store.borrow_mut().remove(id)))
    })
}

/// Offline mix of a timeline: interleaved stereo. `request` is a [`MixdownRequest`] as JSON;
/// every audible clip's source must be stored ([`hfs_source_set`]).
///
/// # Safety
/// `request` must point to `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn hfs_mixdown(request: *const u8, len: usize) -> *mut f32 {
    // SAFETY: the caller guarantees `len` readable bytes at `request`.
    let text = unsafe { input_text(request, len) };
    let mixed = text.and_then(|text| {
        let request = MixdownRequest::from_json(text)?;
        SOURCES.with(|store| mixdown(request, &store.borrow()))
    });
    let unpitched = mixed.as_ref().map_or(0, |m| m.unpitched_clips);
    LAST_UNPITCHED.with(|count| *count.borrow_mut() = unpitched);
    finish(mixed.map(|m| m.samples))
}

/// How many clips of the last [`hfs_mixdown`] have a pitch edit that could not sound, because
/// their source pitch is not analysed yet. They are in the mix without the edit.
#[no_mangle]
pub extern "C" fn hfs_mixdown_unpitched_clips() -> u32 {
    LAST_UNPITCHED.with(|count| *count.borrow())
}

/// Mixes the timeline of `request` (a [`MixdownRequest`]) and writes it to the file `path` in the
/// format of `output` (the kernel's [`OutputSpec`]); both are JSON. Sources as for
/// [`hfs_mixdown`]. Returns 1, or 0 with an error message; a failed export leaves no file.
///
/// # Safety
/// `request`, `output` and `path` must point to as many readable bytes as their lengths say.
#[no_mangle]
pub unsafe extern "C" fn hfs_export(
    request: *const u8,
    request_len: usize,
    output: *const u8,
    output_len: usize,
    path: *const u8,
    path_len: usize,
) -> u32 {
    // SAFETY: the caller guarantees all three lengths.
    let (request, output, path) = unsafe {
        (
            input_text(request, request_len),
            input_text(output, output_len),
            input_text(path, path_len),
        )
    };
    let written = request.and_then(|request| {
        let request = MixdownRequest::from_json(request)?;
        let output: OutputSpec =
            serde_json::from_str(output?).map_err(|e| format!("invalid output format: {e}"))?;
        let path = std::path::Path::new(path?);
        let progress = ProgressCallback::new(host_progress);
        SOURCES.with(|store| export(request, output, path, &store.borrow(), progress))
    });
    status(written.map(|_| ()))
}

/// Pitch analysis of the whole source stored under `id`, as the App analyses a media file. The
/// result is the level of every frame (1.0 = full scale; [`hfs_analyze_level_frames`] of them)
/// and then the MIDI pitch of the same frames (0 = unvoiced). The pitch is missing without the
/// FCPE model and for a source shorter than two frames.
///
/// # Safety
/// `id` must point to `id_len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn hfs_analyze(
    id: *const u8,
    id_len: usize,
    frame_period_ms: f64,
) -> *mut f32 {
    // SAFETY: the caller guarantees `id_len` readable bytes at `id`.
    let id = unsafe { input_text(id, id_len) };
    let analysis =
        id.and_then(|id| SOURCES.with(|store| analyze(&store.borrow(), id, frame_period_ms)));
    finish(analysis.map(|a| {
        LAST_LEVEL_FRAMES.with(|frames| *frames.borrow_mut() = a.level.len());
        [a.level, a.midi].concat()
    }))
}

/// Frames of the last [`hfs_analyze`].
#[no_mangle]
pub extern "C" fn hfs_analyze_level_frames() -> usize {
    LAST_LEVEL_FRAMES.with(|frames| *frames.borrow())
}

/// Declares that the host runs the model `name` (`fcpe` or `nsf_hifigan`). `identity` tells
/// versions of the model file apart, `config` is its config.json (empty for `fcpe`). Returns 1,
/// or 0 with an error message.
///
/// # Safety
/// `name`, `identity` and `config` must point to as many readable bytes as their lengths say.
#[no_mangle]
pub unsafe extern "C" fn hfs_model_enable(
    name: *const u8,
    name_len: usize,
    identity: *const u8,
    identity_len: usize,
    config: *const u8,
    config_len: usize,
) -> u32 {
    // SAFETY: the caller guarantees all three lengths.
    let (name, identity, config) = unsafe {
        (
            input_text(name, name_len),
            input_text(identity, identity_len),
            input_text(config, config_len),
        )
    };
    status(name.and_then(|name| models::enable(name, identity?, config?)))
}

/// How many model runs the last call waits for.
#[no_mangle]
pub extern "C" fn hfs_model_requests() -> usize {
    models::requests().len()
}

/// The input data of request `index`: its inputs one after the other. [`hfs_text_ptr`] then has
/// the description, `{"model":"fcpe","inputs":[{"name":"mel","dims":[1,200,128]}]}`.
#[no_mangle]
pub extern "C" fn hfs_model_request(index: usize) -> *mut f32 {
    finish(models::request(index).map(|(description, data)| {
        LAST_TEXT.with(|text| *text.borrow_mut() = description);
        data
    }))
}

/// Pointer to the last text result (UTF-8, not NUL-terminated).
#[no_mangle]
pub extern "C" fn hfs_text_ptr() -> *const u8 {
    LAST_TEXT.with(|text| text.borrow().as_ptr())
}

/// Byte length of the last text result.
#[no_mangle]
pub extern "C" fn hfs_text_len() -> usize {
    LAST_TEXT.with(|text| text.borrow().len())
}

/// Hands in the output of the next request, in their order. `dims` is its shape as a JSON array.
/// The outputs take effect with the last one. Returns 1, or 0 with an error message; then none
/// was taken.
///
/// # Safety
/// `dims` must point to `dims_len` readable bytes and `data` to `len` readable `f32` values.
#[no_mangle]
pub unsafe extern "C" fn hfs_model_output(
    dims: *const u8,
    dims_len: usize,
    data: *const f32,
    len: usize,
) -> u32 {
    // SAFETY: the caller guarantees both lengths.
    let (dims, data) = unsafe { (input_text(dims, dims_len), input_slice(data, len)) };
    status(OUTPUTS.with(|outputs| outputs.borrow_mut().push(dims?, data)))
}

/// Forgets open requests and outputs: the work is done, or given up.
#[no_mangle]
pub extern "C" fn hfs_model_reset() {
    OUTPUTS.with(|outputs| outputs.borrow_mut().clear());
    models::reset();
}

#[cfg(target_arch = "wasm32")]
fn host_progress(fraction: f64) {
    #[link(wasm_import_module = "hifishifter")]
    extern "C" {
        fn progress(fraction: f64);
    }
    // SAFETY: the host function takes a number and touches no memory of the module.
    unsafe { progress(fraction) }
}

/// Native builds have no host to tell.
#[cfg(not(target_arch = "wasm32"))]
fn host_progress(_fraction: f64) {}

/// Safe core of [`hfs_world_f0`] (shared with the native reference tests).
pub fn world_f0(samples: &[f32], sample_rate: u32, frame_period_ms: f64) -> Vec<f32> {
    hifishifter_kernel::world_vocoder::estimate_f0_hz(samples, sample_rate, frame_period_ms)
}

/// Safe core of [`hfs_world_shift`]. Goes through [`WorldRenderer`], so the module and the
/// native hosts interpolate the pitch curves and join chunks in the same way.
pub fn world_shift(
    samples: &[f32],
    sample_rate: u32,
    frame_period_ms: f64,
    source_midi: &[f32],
    target_midi: &[f32],
) -> Result<Vec<f32>, String> {
    if sample_rate == 0 {
        return Err("WORLD: sample rate is zero".to_string());
    }
    if !(frame_period_ms.is_finite() && frame_period_ms > 0.1) {
        return Err("WORLD: invalid frame period".to_string());
    }
    WorldRenderer.render(&RenderContext {
        mono_pcm: samples,
        channel_index: 0,
        sample_rate,
        seg_start_sec: 0.0,
        seg_end_sec: samples.len() as f64 / f64::from(sample_rate),
        clip_start_sec: 0.0,
        frame_period_ms,
        pitch_edit: target_midi,
        clip_midi: source_midi,
        clip_id: "",
        extra_params: &HashMap::new(),
    })
}

/// Safe core of [`hfs_stretch_offline`].
pub fn stretch_offline(
    samples: &[f32],
    channels: usize,
    sample_rate: u32,
    time_ratio: f64,
) -> Result<Vec<f32>, String> {
    hifishifter_kernel::sstretch::try_time_stretch_interleaved_offline(
        samples,
        channels,
        sample_rate,
        time_ratio,
        0,
    )
}

unsafe fn input_slice<'a>(ptr: *const f32, len: usize) -> &'a [f32] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: forwarded from the entry point's contract.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

unsafe fn input_text<'a>(ptr: *const u8, len: usize) -> Result<&'a str, String> {
    if ptr.is_null() || len == 0 {
        return Ok("");
    }
    // SAFETY: forwarded from the entry point's contract.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).map_err(|e| format!("argument is not UTF-8: {e}"))
}

/// 1 for `Ok`; 0 for an error, which becomes the last error message.
fn status(result: Result<(), String>) -> u32 {
    match result {
        Ok(()) => 1,
        Err(message) => {
            LAST_ERROR.with(|e| *e.borrow_mut() = message);
            0
        }
    }
}

fn finish(result: Result<Vec<f32>, String>) -> *mut f32 {
    match result {
        Ok(values) => {
            LAST_LEN.with(|len| *len.borrow_mut() = values.len());
            into_raw(values)
        }
        Err(message) => {
            LAST_LEN.with(|len| *len.borrow_mut() = 0);
            LAST_ERROR.with(|e| *e.borrow_mut() = message);
            std::ptr::null_mut()
        }
    }
}

fn into_raw(values: Vec<f32>) -> *mut f32 {
    Box::into_raw(values.into_boxed_slice()) as *mut f32
}

/// The WASI libc++ is built with exceptions, the kernel's C++ never throws on valid input,
/// and the module is built without wasm exception handling. A throw aborts, which is what
/// a wasm build without exception support would do anyway.
#[cfg(target_family = "wasm")]
mod cxx_exception_stubs {
    #[no_mangle]
    pub extern "C" fn __cxa_allocate_exception(_size: usize) -> *mut u8 {
        std::process::abort()
    }

    #[no_mangle]
    pub extern "C" fn __cxa_throw(_exception: *mut u8, _type_info: *mut u8, _dtor: *mut u8) -> ! {
        std::process::abort()
    }
}
