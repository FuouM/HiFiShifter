//! CLAP module entry: descriptor, factory, instance lifecycle and extension dispatch.
//!
//! The descriptor declares `ara:supported` (never `ara:required`); REAPER's private-draft
//! discovery path is deliberately not answered.
//!
//! Design notes: docs/backend/hifishifter-clap/entry.md

use crate::abi::cstr;
use crate::abi::*;
use crate::{audio, state};
use hifishifter_plugin_core::sync::MutexExt;
/// Standard plugin factory ID.
const CLAP_PLUGIN_FACTORY_ID: &str = "clap.plugin-factory";
use hifishifter_plugin_core::resource_root::{self, ResourceLayout};
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// Product version (injected per format cdylib, from the same tauri.conf.json).
pub const VERSION: &str = env!("HFS_PRODUCT_VERSION");
/// Finalised ARA factory ID of phase 2 (format suffix avoids pairing ambiguity with VST3 in one
/// process).
pub const ARA_FACTORY_ID: &str = "com.hifishifter.ara.clap";
/// Finalised ARA document archive ID of phase 2.
pub const ARA_ARCHIVE_ID: &str = "com.hifishifter.ara.archive.clap";

static MODULE_PATH: OnceLock<String> = OnceLock::new();

static FEATURES: StaticPtrArray = StaticPtrArray([
    cstr(FEATURE_AUDIO_EFFECT),
    cstr(FEATURE_PITCH_CORRECTION),
    cstr(FEATURE_STEREO),
    // Declares "ARA supported under the finalised protocol", not "REAPER's CLAP ARA works"
    // (see `crate::ara` and the docs page).
    cstr(FEATURE_ARA_SUPPORTED),
    std::ptr::null(),
]);
static DESCRIPTOR: clap_plugin_descriptor_t = clap_plugin_descriptor_t {
    clap_version: CLAP_VERSION,
    id: cstr(PLUGIN_ID),
    name: cstr(PLUGIN_NAME),
    vendor: cstr(VENDOR),
    url: cstr(URL),
    manual_url: cstr(URL),
    support_url: cstr(URL),
    version: { cstr(PRODUCT_VERSION_CSTR) },
    description: cstr(DESCRIPTION),
    features: FEATURES.0.as_ptr(),
};

static FACTORY: clap_plugin_factory_t = clap_plugin_factory_t {
    get_plugin_count: Some(factory_count),
    get_plugin_descriptor: Some(factory_descriptor),
    create_plugin: Some(create_plugin),
};
static RENDER_EXT: crate::render_ext::RenderExt = crate::render_ext::RenderExt::new();
static PORTS_EXT: crate::ports::PortsExt = crate::ports::PortsExt::new();
static TIMER_EXT: crate::timer::TimerExt = crate::timer::TimerExt::new();

/// The `clap_plugin_t` **head** (tombstone) of destroyed instances, kept until `entry.deinit`.
/// The asynchronous `request_callback` may deliver `on_main_thread` after `plugin.destroy`;
/// the cleared head makes a late callback return instead of a use-after-free. Stored as
/// addresses (ownership stays in the `Box`, rebuilt once in `entry.deinit`).
static RETIRED: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// The only dynamic-library entry symbol CLAP requires to be exported.
#[no_mangle]
pub static clap_entry: clap_plugin_entry_t = clap_plugin_entry_t {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(entry_get_factory),
};

unsafe extern "C" fn entry_init(plugin_path: *const c_char) -> bool {
    // Register the format tag first: log prefix, log file name and session header derive from it.
    hifishifter_plugin::set_log_tag("clap");
    hifishifter_plugin_core::guard_ffi(false, || {
        // Resource root and process state (layout migration) before log initialisation, as VST3.
        if !plugin_path.is_null() {
            if let Ok(path) = unsafe { CStr::from_ptr(plugin_path) }.to_str() {
                let _ = MODULE_PATH.set(path.to_owned());
                resource_root::set_module_path(path).ok();
            }
        }
        resource_root::set_layout(ResourceLayout::for_clap()).ok();
        hifishifter_plugin::initialize_process_state();
        // Shared logger; the CLAP shell only adds an optional host sink (`log_host::install`).
        hifishifter_plugin::diagnostics::init();
        // The same line as VST3: it separates "the host only scanned me" from "the host uses me".
        hifishifter_plugin::log_module_loaded();

        // Model registration is idempotent; call it early (migration hook: see
        // `hifishifter_plugin::initialize_process_state`).
        hifishifter_plugin::initialize_resources();

        // Build the ARA runtime here too (as VST3's `GetPluginFactory`).
        let _ = hifishifter_plugin::runtime::runtime();
        true
    })
}

unsafe extern "C" fn entry_deinit() {
    hifishifter_plugin_core::guard_ffi((), || {
        // Shared unload sequence (as VST3's `ExitDll`): window callbacks point into this module.
        if !hifishifter_plugin::shutdown_module() {
            log::warn!("[clap] module deinit with live editor windows; the module stays resident");
        }
        crate::log_host::clear();
        // Release tombstones (see `RETIRED`).
        let retired = std::mem::take(&mut *RETIRED.lock_or_recover());
        for address in retired {
            // SAFETY: every address was written by `Box::into_raw` in `plugin_destroy` and is
            // dequeued once.
            drop(unsafe { Box::from_raw(address as *mut clap_plugin_t) });
        }
        log::info!("[clap] module shutdown");
        // Flush early log lines still buffered in the grace period.
        hifishifter_plugin::diagnostics::flush_pending();
        hifishifter_plugin::diagnostics::write_session_footer("shutdown");
    })
}

unsafe extern "C" fn entry_get_factory(factory_id: *const c_char) -> *const c_void {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        if factory_id.is_null() {
            return std::ptr::null();
        }
        let Ok(id) = unsafe { CStr::from_ptr(factory_id) }.to_str() else {
            return std::ptr::null();
        };
        if id == CLAP_PLUGIN_FACTORY_ID {
            return (&raw const FACTORY).cast::<c_void>();
        }
        // Entry-level ARA factory table (same ARAFactory as VST3).
        crate::ara::entry_extension(id)
    })
}

unsafe extern "C" fn factory_count(_factory: *const clap_plugin_factory_t) -> u32 {
    hifishifter_plugin_core::guard_ffi(0, || 1)
}
unsafe extern "C" fn factory_descriptor(
    _f: *const clap_plugin_factory_t,
    index: u32,
) -> *const clap_plugin_descriptor_t {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        if index == 0 {
            &raw const DESCRIPTOR
        } else {
            std::ptr::null()
        }
    })
}

/// All mutable state of one CLAP instance.
pub struct Instance {
    /// Audio time state (sample rate / render mode / observed transport). Never a process-level
    /// static: instances in one host process would overwrite each other.
    pub audio: audio::AudioState,
    pub host: *const clap_host_t,
    pub plugin: *const clap_plugin_t,
    /// Extension ownership of this instance: document binding, renderer allocation, capture
    /// store and editor session. Every instance has one (not only ARA instances): it is the only
    /// carrier of the shared semantics.
    pub owner: std::sync::Arc<hifishifter_plugin::render::extension::ExtensionOwner>,
    /// Instance-level ARA binder; `None` when the runtime is unavailable (Capture form).
    pub ara: Option<std::sync::Arc<hifishifter_plugin::ara::binder::AraBinder>>,
    /// Whether `plugin->init` succeeded. CLAP calls it once per instance.
    pub initialized: AtomicBool,
    /// Whether `plugin->activate` succeeded; `process` must come after it.
    pub active: AtomicBool,
    /// Between `start_processing` and `stop_processing`.
    pub processing: AtomicBool,
    /// Whether `process` is running (guards against concurrent audio callbacks on one instance).
    pub in_process: AtomicBool,
    /// This instance's in-process lease; `live_owners()` looks only at this table, so an instance
    /// without a lease does not exist for the heartbeat, editor link or diagnostics.
    pub route: hifishifter_plugin::editor::RouteLease,
    /// Timer id registered with `clap.timer-support`; `u32::MAX` = not attached. One per
    /// instance: the host calls `on_timer` per instance.
    pub timer_id: std::sync::atomic::AtomicU32,
}

unsafe extern "C" fn create_plugin(
    _factory: *const clap_plugin_factory_t,
    host: *const clap_host_t,
    plugin_id: *const c_char,
) -> *const clap_plugin_t {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        if plugin_id.is_null() || host.is_null() {
            return std::ptr::null();
        }
        let requested = unsafe { CStr::from_ptr(plugin_id) }
            .to_string_lossy()
            .into_owned();
        // Resolve the host identity before the first log line (it names the log file).
        hifishifter_plugin::resolve_host_identity();

        // One line per instance: how many instances the host creates per ARA document shows
        // whether its ARA implementation is complete.
        log::info!("[clap] create_plugin id={requested}");
        if requested.as_bytes() != b"com.hifishifter.clap" {
            log::warn!("[clap] create_plugin rejected unknown id={requested}");
            return std::ptr::null();
        }
        if !unsafe { clap_version_is_compatible((*host).clap_version) } {
            log::warn!("[clap] create_plugin rejected incompatible clap version from host");
            return std::ptr::null();
        }
        // The host self-reports name and version in `clap_host_t`; never branch on the name.
        let host_name = unsafe { clap_host_string((*host).name) };
        let host_version = unsafe { clap_host_string((*host).version) };

        let owner = std::sync::Arc::new({
            let owner = hifishifter_plugin::render::extension::ExtensionOwner::default();
            owner.note_host_self_report(host_name.as_deref(), host_version.as_deref());
            owner
        });
        // Warm the one-time switches the first audio block reads (as VST3).
        owner.warm_audio_caches();
        let route = hifishifter_plugin::editor::RouteLease::new(&owner);
        let instance = Box::new(Instance {
            audio: audio::AudioState::default(),
            host,
            plugin: std::ptr::null(),
            owner,
            ara: None,
            initialized: AtomicBool::new(false),
            active: AtomicBool::new(false),
            processing: AtomicBool::new(false),
            in_process: AtomicBool::new(false),
            route,
            timer_id: std::sync::atomic::AtomicU32::new(u32::MAX),
        });
        let plugin = Box::new(clap_plugin_t {
            desc: &raw const DESCRIPTOR,
            plugin_data: Box::into_raw(instance).cast(),
            init: Some(plugin_init),
            destroy: Some(plugin_destroy),
            activate: Some(plugin_activate),
            deactivate: Some(plugin_deactivate),
            start_processing: Some(start_processing),
            stop_processing: Some(stop_processing),
            reset: Some(reset_processing),
            process: Some(plugin_process),
            get_extension: Some(plugin_get_extension),
            on_main_thread: Some(on_main_thread),
        });
        let ptr: *const clap_plugin_t = Box::into_raw(plugin);
        unsafe { crate::instance_mut(ptr) }.plugin = ptr;
        ptr
    })
}

/// Reads a host-provided CLAP string; null or non-UTF-8 is `None` (identity is only a
/// diagnostic fact, so a bad pointer must not crash scanning).
/// # Safety
/// `text` must be a NUL-terminated string valid for this call, or null.
unsafe fn clap_host_string(text: *const c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    let bytes = unsafe { CStr::from_ptr(text) }.to_str().ok()?.trim();
    (!bytes.is_empty()).then(|| bytes.to_owned())
}

fn clap_version_is_compatible(v: clap_version_t) -> bool {
    v.major >= 1
}

/// Gets the instance from a `clap_plugin_t`; null or destroyed returns `None`.
/// # Safety
/// `plugin` must point at a not yet destroyed `clap_plugin_t` created by this module.
pub unsafe fn instance(plugin: *const clap_plugin_t) -> Option<&'static Instance> {
    if plugin.is_null() {
        return None;
    }
    let data = unsafe { (*plugin).plugin_data };
    if data.is_null() {
        return None;
    }
    Some(unsafe { &*data.cast::<Instance>() })
}
/// Mutable version; used only inside this module's lifecycle callbacks.
/// # Safety
/// Only callable from this crate's lifecycle callbacks; no other mutable reference may be held.
pub unsafe fn instance_mut(plugin: *const clap_plugin_t) -> &'static mut Instance {
    unsafe { &mut *(*plugin).plugin_data.cast::<Instance>() }
}

unsafe extern "C" fn plugin_init(plugin: *const clap_plugin_t) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return false;
        };
        // CLAP: init() is called exactly once per instance, on the main thread.
        // A second call is a host bug; returning false is safer than re-running
        // side effects (logger registration, ARA attach) twice.
        if instance.initialized.swap(true, Ordering::AcqRel) {
            log::warn!("[clap] duplicate plugin.init rejected");
            return false;
        }
        if instance.host.is_null() {
            return false;
        }
        crate::log_host::install(instance.host);
        // Host identity comes only from the shared `resolve_host_identity`; do not call
        // `note_host_application` here (a second renaming source).
        hifishifter_plugin::resolve_host_identity();
        // SAFETY: this is the host-called plugin.init; `plugin` is this instance's record.
        unsafe { crate::ara::attach(plugin) };
        // The tick is attached in init, not activate (the editor may open on an inactive
        // instance); without timer-support it hangs itself through `request_callback`.
        if !unsafe { crate::timer::acquire(plugin) } {
            unsafe { crate::timer::request_main_thread(instance.host) };
        }
        log::info!("[clap] instance initialized");
        true
    })
}
unsafe extern "C" fn plugin_destroy(plugin: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        if plugin.is_null() {
            return;
        }
        let data = unsafe { (*plugin).plugin_data };
        if data.is_null() {
            // Early return: a repeated destroy would enqueue the tombstone twice (double free).
            log::warn!("[clap] duplicate destroy ignored");
            return;
        }
        if let Some(instance) = unsafe { crate::instance(plugin) } {
            // destroy() requires !active. Refuse to free a live audio instance.
            if instance.active.load(Ordering::Acquire) {
                log::error!("[clap] destroy called while active; leaking instead of crashing");
                return;
            }
            // If the host skipped `gui.destroy`, the window and link must vanish with the instance.
            unsafe { crate::gui::forget(plugin) };
            unsafe { crate::timer::release(plugin) };

            // Component termination (stops the session actor and prepare workers), as VST3.
            instance.owner.component_terminated();
        }
        unsafe { drop(Box::from_raw(data.cast::<Instance>())) };
        // Free only the instance and keep the head (see `RETIRED`).
        let mut header = unsafe { Box::from_raw(plugin.cast_mut()) };
        header.plugin_data = std::ptr::null_mut();
        RETIRED
            .lock_or_recover()
            .push(Box::into_raw(header) as usize);
    })
}
unsafe extern "C" fn plugin_activate(
    plugin: *const clap_plugin_t,
    sample_rate: f64,
    min: u32,
    max: u32,
) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return false;
        };
        if !instance.initialized.load(Ordering::Acquire) {
            log::error!("[clap] activate before init rejected");
            return false;
        }
        if instance.active.swap(true, Ordering::AcqRel) {
            log::error!("[clap] duplicate activate rejected");
            return false;
        }
        if !sample_rate.is_finite() || sample_rate <= 0.0 || min == 0 || max < min {
            instance.active.store(false, Ordering::Release);
            return false;
        }
        // Accepted domain equals VST3's (shared SUPPORTED_SAMPLE_RATE).
        if !hifishifter_plugin::render::extension::SUPPORTED_SAMPLE_RATE.contains(&sample_rate) {
            log::warn!(
                "[clap] activate refused: sampleRate={sample_rate} is outside {}..={}",
                hifishifter_plugin::render::extension::SUPPORTED_SAMPLE_RATE.start(),
                hifishifter_plugin::render::extension::SUPPORTED_SAMPLE_RATE.end()
            );
            instance.active.store(false, Ordering::Release);
            return false;
        }
        instance.audio.set_sample_rate(sample_rate);
        // Record `maxSamplesPerBlock` for the diagnostic bundle, as VST3's setupProcessing.
        instance
            .owner
            .note_max_samples_per_block(i32::try_from(max).unwrap_or(i32::MAX));
        // Shared setup sequence as VST3's setupProcessing (`ExtensionOwner::setup_processing`);
        // CLAP has no separate setup callback, so activate carries it.
        if let Err(error) = instance
            .owner
            .setup_processing(sample_rate, instance.audio.is_offline())
        {
            log::warn!("[clap] offline preparation at activate failed: {error}");
        }
        // Same method as VST3's setActive(true); the ARA binding window closes here.
        instance.owner.component_activated();
        // The host-side tick is already attached in `plugin.init`.
        log::info!("[clap] activated at {sample_rate} Hz, block {min}..={max}");
        true
    })
}
unsafe extern "C" fn plugin_deactivate(plugin: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return;
        };
        if instance.processing.load(Ordering::Acquire) {
            log::error!("[clap] deactivate while processing rejected");
            return;
        }
        if !instance.active.swap(false, Ordering::AcqRel) {
            log::warn!("[clap] deactivate on an inactive instance");
            return;
        }
        instance.audio.set_render_mode(CLAP_RENDER_REALTIME);
        // The tick lives until `plugin.destroy`: the editor window may stay open while inactive.
        instance.owner.component_deactivated();
    })
}
unsafe extern "C" fn start_processing(plugin: *const clap_plugin_t) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return false;
        };
        if !instance.active.load(Ordering::Acquire)
            || instance.processing.swap(true, Ordering::AcqRel)
        {
            log::error!("[clap] start_processing in an invalid state rejected");
            return false;
        }
        instance
            .owner
            .processing_started(instance.audio.is_offline());
        true
    })
}
unsafe extern "C" fn stop_processing(plugin: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        if let Some(instance) = unsafe { crate::instance(plugin) } {
            instance.processing.store(false, Ordering::Release);
            // Same method as VST3's setProcessing(false).
            instance.owner.processing_stopped();
        }
    })
}
unsafe extern "C" fn reset_processing(plugin: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        // `reset` drops state surviving across process calls (stream geometry, play position,
        // rung latch, capture clock): the same sequence as `processing_stopped`.
        if let Some(instance) = unsafe { crate::instance(plugin) } {
            instance.owner.processing_reset();
        }
    })
}

#[cfg(test)]
mod panic_injection {
    use std::cell::Cell;

    // Test builds only: makes `plugin_process_body` panic to verify the outer `catch_unwind`
    // layering. `thread_local` because cases run in parallel.
    std::thread_local! {
        static FORCE_PANIC: Cell<bool> = const { Cell::new(false) };
    }

    pub fn arm() {
        FORCE_PANIC.with(|flag| flag.set(true));
    }

    pub fn disarm() {
        FORCE_PANIC.with(|flag| flag.set(false));
    }

    pub fn maybe_panic() {
        if FORCE_PANIC.with(Cell::get) {
            panic!("clap audio callback panic injection (test only)");
        }
    }
}

/// RAII guard for the `in_process` re-entry flag: a panic must not leave the flag stuck at true,
/// which would refuse every later block as "concurrent".
struct InProcessGuard<'a> {
    flag: &'a std::sync::atomic::AtomicBool,
}

impl Drop for InProcessGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

/// Host audio callback: **only** panic containment, slow-block metering and result-code mapping.
///
/// The guard must sit at this layer: a panic crossing the `extern` boundary is UB and takes the
/// whole DAW session (`check-ffi-guards.py` enforces it per entry). The outer `catch_unwind` only
/// writes shared atomics (`audio_stats::note_panic`) and does **not log**: the audio thread must
/// not write files or take the log lock (`realtime_callbacks_do_not_enter_the_file_logger`). The
/// inner body must not wrap `guard_ffi` again, or the outer layer would never see the panic.
unsafe extern "C" fn plugin_process(
    plugin: *const clap_plugin_t,
    process: *const clap_process_t,
) -> i32 {
    let started = std::time::Instant::now();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        plugin_process_body(plugin, process)
    }));
    hifishifter_plugin::audio_stats::note_block_elapsed(started.elapsed());
    match outcome {
        Ok(code) => code,
        Err(_) => {
            // Count + error code, no log: aligned with VST3's `audio_process`.
            hifishifter_plugin::audio_stats::note_panic();
            // CLAP semantics: returning an error => the host must discard this block's output.
            CLAP_PROCESS_ERROR
        }
    }
}

unsafe fn plugin_process_body(plugin: *const clap_plugin_t, process: *const clap_process_t) -> i32 {
    if process.is_null() {
        return CLAP_PROCESS_ERROR;
    }
    let Some(instance) = (unsafe { crate::instance(plugin) }) else {
        return CLAP_PROCESS_ERROR;
    };
    // [audio-thread & active_state & processing_state]: refuse any other
    // combination instead of silently reading a half-initialised state.
    if !instance.active.load(Ordering::Acquire) || !instance.processing.load(Ordering::Acquire) {
        // Per-block path: only atomic counters, never the file-log lock.
        hifishifter_plugin::audio_stats::note_invalid_state_rejection();
        return CLAP_PROCESS_ERROR;
    }
    if instance.in_process.swap(true, Ordering::AcqRel) {
        hifishifter_plugin::audio_stats::note_concurrent_process_rejection();
        return CLAP_PROCESS_ERROR;
    }
    // The guard takes over after the swap: both normal return and panic clear the flag.
    let _in_process_guard = InProcessGuard {
        flag: &instance.in_process,
    };
    // The injection point must come after swap(true) so the panic passes through the guard's Drop.
    #[cfg(test)]
    panic_injection::maybe_panic();
    let result = (|| {
        let Some(process) = (unsafe { process.as_ref() }) else {
            return CLAP_PROCESS_ERROR;
        };
        // One path only: `ExtensionOwner::process_audio` (as VST3); the shell translates buffer and
        // transport and maps the outcome to a CLAP return code.
        use hifishifter_plugin::render::extension::RenderOutcome;
        let _ = instance;
        match unsafe { crate::process::process_audio(plugin, process) } {
            // Host data unusable / shape unsupported: report it as is.
            RenderOutcome::Invalid | RenderOutcome::Unsupported => CLAP_PROCESS_ERROR,
            // Filled / zeroed / passed through: this block is handled.
            RenderOutcome::Done => CLAP_PROCESS_CONTINUE,
            // NotReady (offline, snapshot not ready) is a failure too: success would let the host
            // bake silence in.
            RenderOutcome::NotReady => CLAP_PROCESS_ERROR,
        }
    })();
    result
}

unsafe extern "C" fn plugin_get_extension(
    plugin: *const clap_plugin_t,
    id: *const c_char,
) -> *const c_void {
    hifishifter_plugin_core::guard_ffi(std::ptr::null(), || {
        if id.is_null() {
            return std::ptr::null();
        }
        let Ok(id) = unsafe { CStr::from_ptr(id) }.to_str() else {
            return std::ptr::null();
        };
        match id {
            "clap.state" => return (&raw const state::STATE_EXT).cast(),
            "clap.render" => return (&raw const RENDER_EXT).cast(),
            "clap.audio-ports" => return (&raw const PORTS_EXT).cast(),
            "clap.timer-support" => return (&raw const TIMER_EXT).cast(),
            "clap.latency" => return (&raw const crate::latency_tail::LATENCY_EXT).cast(),
            "clap.tail" => return (&raw const crate::latency_tail::TAIL_EXT).cast(),
            "clap.gui" => return (&raw const crate::gui::GUI_EXT).cast(),
            _ => {}
        }
        crate::ara::get_extension(plugin, id)
    })
}

unsafe extern "C" fn on_main_thread(plugin: *const clap_plugin_t) {
    hifishifter_plugin_core::guard_ffi((), || {
        // Control returns to the main thread via `clap_host.request_callback`; same tick as VST3.
        hifishifter_plugin::editor::host_main_thread_tick();
        // Request again: a host without `clap.timer-support` does not come back by itself. With a
        // timer no re-request is made.
        if let Some(instance) = unsafe { crate::instance(plugin) } {
            if instance.timer_id.load(Ordering::Acquire) == u32::MAX {
                unsafe { crate::timer::request_main_thread(instance.host) };
            }
        }
    })
}

#[cfg(test)]
mod tests;
