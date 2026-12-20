//! The VST3 plugin shell of HiFiShifter: ABI translation only, logic lives in the shared layer.
//!
//! Design notes: docs/backend/hifishifter-vst3/lib.md

// Clippy policy: exemptions inherited from the original crate (see the design notes).
#![allow(
    // Test fixtures allocate playback snapshots one `Box` each (stand-ins for host handles).
    clippy::vec_box,
    // The test module sits next to the code under test; reordering has no semantic gain.
    clippy::items_after_test_module,
    // Test wait loops poll `while <invariant>`; the timeout is the deadline assertion inside.
    clippy::while_immutable_condition,
)]

pub mod ara_entry;
pub mod connection;
pub mod view;
pub mod vst3;

use std::ffi::c_void;

/// Product version (for display), injected by `build.rs` from `src-tauri/tauri.conf.json`
/// (not `CARGO_PKG_VERSION`).
pub(crate) const VERSION: &str = env!("HFS_PRODUCT_VERSION");

/// Disables async session prewarm before `main` in the test binary: libtest has no exit hook
/// and tearing the prewarm thread down mid-session crashes the process.
#[cfg(test)]
mod test_prewarm_guard {
    #[ctor::ctor(unsafe)]
    fn disarm_async_session_prewarm() {
        hifishifter_kernel::vocoder_ort_session::set_async_session_prewarm(false);
    }
}

/// Resource-root registration for the VST3 bundle layout plus process-level initialization.
/// Order matches `entry_init` of `hifishifter-clap` (see the design notes).
fn register_bundle_layout_and_initialize() {
    // The resource root must be in place before anything reads resources next to this module.
    if let Ok(module) = hifishifter_plugin::editor::resources::module_path() {
        let _ = hifishifter_plugin_core::resource_root::set_layout(
            hifishifter_plugin_core::resource_root::ResourceLayout::BundleContents,
        );
        let _ = hifishifter_plugin_core::resource_root::set_module_path(module);
    }
    hifishifter_plugin::initialize_process_state();
}

/// Module-level initialization shared by the entries of all three platforms.
///
/// Returns `true` even on failure so the host lists the classes and the reason is in the log;
/// a panic is the exception (`guard_ffi` returns `false`).
fn module_initialize() -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        // Register the format tag explicitly (source of the log file name and session header).
        hifishifter_plugin::set_log_tag("vst3");
        register_bundle_layout_and_initialize();
        hifishifter_plugin::diagnostics::init();
        // Host scans reach this point too; this line tells "only scanned" from "really used".
        hifishifter_plugin::log_module_loaded();
        hifishifter_plugin::initialize_resources();
        // Build the ARA runtime at module entry: a factory query may precede any component.
        let _ = hifishifter_plugin::runtime::runtime();
        true
    })
}

/// Module-level teardown before the host's last release. Same order as `entry_deinit` of
/// `hifishifter-clap`: `shutdown_module` (editor + slow lane) first, then flush buffered logs.
fn module_shutdown() -> bool {
    let result = hifishifter_plugin::shutdown_module();
    hifishifter_plugin::diagnostics::flush_pending();
    hifishifter_plugin::diagnostics::write_session_footer("shutdown");
    result
}

/// VST3 module entry: returns `IPluginFactory*` (the ARA runtime is built first).
#[no_mangle]
pub extern "system" fn GetPluginFactory() -> *mut c_void {
    hifishifter_plugin_core::guard_ffi(std::ptr::null_mut(), || {
        hifishifter_plugin::set_log_tag("vst3");
        register_bundle_layout_and_initialize();
        hifishifter_plugin::diagnostics::init();
        hifishifter_plugin::log_module_loaded();
        // The IID layout is logged because a wrong layout otherwise fails invisibly.
        hifishifter_plugin::log_line(&format!(
            "iid layout: {} ({})",
            hifishifter_plugin::vst3_abi::iid_layout(),
            std::env::consts::OS
        ));
        hifishifter_plugin::initialize_resources();
        let _ = hifishifter_plugin::runtime::runtime();
        vst3::get_plugin_factory()
    })
}

/// VST3 module init entry (Windows: REAPER calls it explicitly after `LoadLibrary`).
#[no_mangle]
pub extern "system" fn InitDll() -> bool {
    hifishifter_plugin_core::guard_ffi(false, module_initialize)
}

/// VST3 module unload entry (Windows).
#[no_mangle]
pub extern "system" fn ExitDll() -> bool {
    hifishifter_plugin_core::guard_ffi(false, module_shutdown)
}

// DLL_PROCESS_ATTACH: thread DPI promotion for the VEGAS family wrapper layer.
// Runs in `DllMain` because `InitDll` is not guaranteed to be called by sfvstwrap.
// Loader lock: only unsynchronized kernel32 operations (see
// `host_identity::promote_wrapper_thread_dpi`); no COM, no threads, no file I/O.
#[cfg(windows)]
#[no_mangle]
extern "system" fn DllMain(
    _module: *mut core::ffi::c_void,
    reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> i32 {
    // Only DLL_PROCESS_ATTACH (winbase.h); thread attach and detach are left alone (unload
    // cleanup is the job of `ExitDll`; no side effects under the loader lock).
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        hifishifter_plugin::host_identity::promote_wrapper_thread_dpi();
    }
    1 // TRUE: never block loading
}

// Unix module entries. All three entry sets are exported explicitly: a host that cannot find an
// entry symbol reports no error, only "0 classes". The macOS parameter is a raw pointer because
// `CFBundleRef` is never read (no CoreFoundation link dependency).

/// Linux module entry; the SDK calls it after `dlopen` (the module handle is unused).
#[cfg(unix)]
#[no_mangle]
pub extern "C" fn ModuleEntry(_module: *mut c_void) -> bool {
    // The guard sits on the entry: a panic crossing an extern boundary aborts.
    hifishifter_plugin_core::guard_ffi(false, module_initialize)
}

/// Linux module unload entry.
#[cfg(unix)]
#[no_mangle]
pub extern "C" fn ModuleExit() -> bool {
    hifishifter_plugin_core::guard_ffi(false, module_shutdown)
}

/// macOS bundle entry (`CFBundleRef` passed as a raw pointer).
#[cfg(target_os = "macos")]
#[no_mangle]
pub extern "C" fn bundleEntry(_bundle: *mut c_void) -> bool {
    hifishifter_plugin_core::guard_ffi(false, module_initialize)
}

/// macOS bundle unload entry.
#[cfg(target_os = "macos")]
#[no_mangle]
pub extern "C" fn bundleExit() -> bool {
    hifishifter_plugin_core::guard_ffi(false, module_shutdown)
}
