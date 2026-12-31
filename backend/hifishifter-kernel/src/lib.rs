//! HiFiShifter's offline audio kernel: the part that depends on neither Tauri nor an audio device.
//!
//! Design notes: docs/backend/hifishifter-kernel/lib.md

// Style lints accepted on purpose are listed one by one (see the docs page); defect lints
// keep their default level.
#![allow(
    // Audio/DSP functions naturally take a group of related parameters; a struct would only
    // turn call sites into literals.
    clippy::too_many_arguments,
    // `!(x > 0.0)` is deliberate NaN semantics: a NaN comparison is false, so the negation is
    // true and invalid values count as inactive.
    clippy::neg_cmp_op_on_partial_ord,
    // Doc continuation indent is pure layout.
    clippy::doc_lazy_continuation,
    // `if d != 0 { a / d }` equals `a.checked_div(d)` and matches the surrounding explicit
    // bounds checks in numeric code.
    clippy::manual_checked_ops,
    // These cache structures have no `is_empty` semantics; adding one would only satisfy the lint.
    clippy::len_without_is_empty,
)]

// The single computation point of user-level directories (shared by the app and the plugin)
// and the one-time migration that comes with it. Keep both first: every module that writes
// to disk builds on the paths they give.
pub mod app_paths;
pub mod app_paths_migrate;
pub mod build_info;
pub mod byte_budget_cache;
pub mod config_location;
pub mod engine_command;
pub mod env_config;
pub mod envelope;
pub mod event_names;
pub mod events;
// File-type filter vocabulary of the save-as / open dialogs: shared by the plugin
// (COM/GTK/Cocoa) and the standalone app (rfd).
pub mod file_types;
pub mod host;
pub mod log_limiter;
pub mod log_policy;
pub mod log_settings;
pub mod logfile;
pub mod model_paths;
pub mod model_store;
pub mod param_blocks;
pub mod rt_retirement;
pub mod sync;
pub mod ui_settings_apply;
pub mod util;

// Model-path getters live on the crate root: the vocoder and FCPE modules call
// `crate::nsf_hifigan_model_dir()` style functions, so no call site needs changing.
pub use model_paths::{fcpe_onnx_path, game_model_dir, hnsep_model_dir, nsf_hifigan_model_dir};

/// Hot-path debug log through the unified `log::debug!` pipeline; formatting cost only
/// arises when the user picks the "High" verbosity. Defined here because macros are
/// text-scoped and the kernel modules that call it moved out of the app crate.
macro_rules! debug_eprintln {
    ($($arg:tt)*) => {
        log::debug!($($arg)*);
    }
}

/// Rate-limited warning: at most one per call site per 10 s; the number suppressed inside the
/// window is added by a `[throttled]` summary line before the next output.
macro_rules! log_warn_limited {
    ($($arg:tt)*) => {
        $crate::log_limiter::emit_limited(
            log::Level::Warn,
            file!(),
            line!(),
            format_args!($($arg)*),
        )
    };
}

/// Warning rate limited by a dynamic key: at most one per key per 10 s.
///
/// `log_warn_limited!` buckets by compile-time call site (one line firing in a loop); this
/// buckets by runtime key (one call site carrying many errors, e.g. frontend invoke failures,
/// one class per method name). Both share the same 10 s window semantics.
#[allow(unused_macros)]
macro_rules! log_warn_limited_key {
    ($key:expr, $($arg:tt)*) => {
        $crate::log_limiter::emit_limited_key(
            log::Level::Warn,
            $key,
            format_args!($($arg)*),
        )
    };
}

pub mod editor;
pub mod error_code;
pub mod hfspeaks_v2;
pub mod interchange;
pub mod search;
pub mod state;

pub mod fade_axes;
pub mod fade_curves;
pub mod frame_grid;
pub mod gain;
pub mod models;
pub mod param_defaults;
pub mod pitch_bridge;
pub mod pitch_config;
pub mod vibrato;

#[cfg(feature = "soundtouch")]
pub mod soundtouch;
pub mod sstretch;
pub mod time_stretch;

pub mod audio_utils;
pub mod encode;
pub mod media;
pub mod midi_clipboard;
pub mod midi_edit;
pub mod midi_event_table;
pub mod midi_export;
pub mod midi_import;
pub mod midi_preview;
pub mod midi_take;
pub mod pitch_midi_export;
pub mod tempo_integration;

pub mod clip_render;
pub mod mixdown;
pub mod render_cache;
pub mod render_key;
pub mod renderer;
pub mod seam;
pub mod synth_clip_cache;

pub mod formant_cache;
pub mod formant_morph;
pub mod glottal_rd;
pub mod growl;
pub mod hnsep_chunk;
pub mod hnsep_dsp;
#[cfg(feature = "onnx")]
pub mod hnsep_resources;
#[cfg(not(feature = "onnx"))]
#[path = "hnsep_resources_stub.rs"]
pub mod hnsep_resources;
pub mod host_pcm_cache;
pub mod rd_tension;
pub mod world_vocoder;

pub mod mel_utils;

// `nsf_hifigan_onnx` / `hnsep_onnx` / `fcpe_onnx` use their stubs when the `onnx` feature is
// off. `#[path]` replaces the module name directly, so call sites need no cfg at all.
#[cfg(feature = "onnx")]
pub mod nsf_hifigan_onnx;
#[cfg(not(feature = "onnx"))]
#[path = "nsf_hifigan_onnx_stub.rs"]
pub mod nsf_hifigan_onnx;

#[cfg(feature = "onnx")]
pub mod hnsep_onnx;
#[cfg(not(feature = "onnx"))]
#[path = "hnsep_onnx_stub.rs"]
pub mod hnsep_onnx;

pub mod host_inference;

pub mod fcpe_dsp;
#[cfg(feature = "onnx")]
pub mod fcpe_onnx;
#[cfg(not(feature = "onnx"))]
#[path = "fcpe_onnx_stub.rs"]
pub mod fcpe_onnx;

#[cfg(feature = "onnx")]
pub mod vocoder_ort_session;

#[cfg(feature = "onnx")]
pub(crate) mod ort;

// GPU info / DirectML adapters: real implementation on Windows, stub elsewhere.
#[cfg(target_os = "windows")]
pub mod gpu_info;
#[cfg(not(target_os = "windows"))]
#[path = "gpu_info_stub.rs"]
pub mod gpu_info;

// Process-wide counter for "diagnostics running → mute the realtime path". Not Windows-only:
// the writers are kernel warm-up / benchmarks and the readers are the app's audio callback and
// the plugin's realtime output stage, which exist on all three platforms. Do not gate it
// with cfg(windows).
pub mod diagnostics_busy;

// DirectML adapter enumeration: the real implementation uses DXGI from the windows crate, so
// Windows only.
#[cfg(target_os = "windows")]
pub mod dml_adapters;
#[cfg(not(target_os = "windows"))]
#[path = "dml_adapters_stub.rs"]
pub mod dml_adapters;

pub mod pitch_analysis;
pub mod pitch_editing;
pub mod streaming_pitch;

// GAME auto note chunking. With the `onnx` feature off the config / splitting / post-processing
// stay and only the inference function is absent; callers probe capability and fall back to VAD.
pub mod game_onnx;

pub mod channel_decision;
pub mod channel_mode;
pub mod channel_policy;
pub mod channel_scan;
pub mod stereo_detect;

pub mod take_geometry;

pub mod host_value;

pub mod clip_rendering_state;
pub mod config;
pub mod folder_scan;
pub mod media_paths;
pub mod note_blocks;
pub mod notebook_assets;
pub mod project;
pub mod silence_detect;
pub mod temp_manager;
pub mod unicode_path;
pub mod validation;

// `target_arch` is required (see the docs page). This line must match `pub mod
// vslib_processor;` in `renderer/mod.rs` and `pub(crate) use hifishifter_kernel::vslib;` in
// the app-side `lib.rs` verbatim; `scripts/checks/check-vslib-arch-gate.py` checks all three.
#[cfg(all(feature = "vslib", target_os = "windows", target_arch = "x86_64"))]
pub mod vslib;

pub mod metronome;

// `std::env::set_var` is process-wide and cargo runs tests in parallel. Every module that
// changes `HIFISHIFTER_*` variables must share this one lock; one lock per module is no lock.
#[cfg(test)]
pub(crate) mod test_env {
    use crate::sync::MutexExt;
    use std::sync::{Mutex, MutexGuard};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Takes the lock (poisoning is recovered with `lock_or_recover`, no panic).
    pub(crate) fn guard() -> MutexGuard<'static, ()> {
        ENV_LOCK.lock_or_recover()
    }
}

// The `streaming_pitch` check that peak working set is independent of media length can only
// be verified by really measuring allocation. `#[global_allocator]` is per crate, so the
// kernel's test binary needs its own copy (identical to the app's). Test builds only; release
// binaries use the system allocator.
#[cfg(test)]
pub mod alloc_probe {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);

    pub struct CountingAllocator;

    impl CountingAllocator {
        fn record_add(bytes: usize) {
            let live = LIVE.fetch_add(bytes, Ordering::Relaxed) + bytes;
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        fn record_sub(bytes: usize) {
            LIVE.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null() {
                Self::record_add(layout.size());
            }
            ptr
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            Self::record_sub(layout.size());
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let ptr = unsafe { System.alloc_zeroed(layout) };
            if !ptr.is_null() {
                Self::record_add(layout.size());
            }
            ptr
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
            if !new_ptr.is_null() {
                Self::record_sub(layout.size());
                Self::record_add(new_size);
            }
            new_ptr
        }
    }

    /// Peak newly resident allocation (bytes) while `f` runs, relative to the live bytes at entry.
    ///
    /// Precondition: the counter is process-wide, so no other thread may allocate during the
    /// call; run serially (see the `#[ignore]` note at the `streaming_pitch` call site and
    /// `--test-threads=1`).
    pub fn measure_peak_alloc<T>(f: impl FnOnce() -> T) -> (T, usize) {
        let base = LIVE.load(Ordering::Relaxed);
        PEAK.store(base, Ordering::Relaxed);
        let out = f();
        let peak = PEAK.load(Ordering::Relaxed);
        (out, peak.saturating_sub(base))
    }
}

#[cfg(test)]
#[global_allocator]
static TEST_ALLOCATOR: alloc_probe::CountingAllocator = alloc_probe::CountingAllocator;
