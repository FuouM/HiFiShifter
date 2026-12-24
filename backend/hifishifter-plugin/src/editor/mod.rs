//! In-plugin native GUI host; the native view starts no standalone app and does not take over
//! the host message loop.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/mod.md
mod browser_files;
// The MCP dialog's "Open MCP docs" uses the same OS-default-app helper as the file browser;
// browser_files owns the Windows/non-Windows split, so re-export rather than duplicate it.
pub(crate) use browser_files::open_with_default_app as open_path_with_default_app;
pub(crate) mod commands;
pub(crate) mod errors;
mod events;
mod formant;
pub(crate) mod log_settings;
mod source_files;
// Host key relay policy (cross-platform: the Policy has no cfg, one primitive per platform).
pub(crate) mod host_key_relay;
pub(crate) mod host_threads;
pub(crate) mod media_identity;
mod notebook;
// Non-test builds only (tests must not delete real user temp directories).
pub(crate) mod capture_edits;
mod param_curves;
// Embedded editor: format-agnostic Policy plus platform primitives (see `gui::EditorView`).
pub mod gui;
#[cfg(not(windows))]
pub(crate) mod platform_services;
mod plugin_diagnostics;
pub mod port;
pub(crate) mod private_groups;
pub mod resources;
pub(crate) mod routing;
pub mod session;
pub(crate) mod slow_lane;
pub(crate) mod sweep_reason;
mod syllable_reply;
#[cfg(not(test))]
mod temp_sweep;
pub(crate) mod vocalshifter_paste;

pub(crate) mod workspace;

/// Temp directory sweep table: "local data subdirectory -> directory name prefix".
pub(crate) const TEMP_SWEEP_TARGETS: &[(&str, &str)] = &[
    ("webview", "view-"),
    ("webview", "clap-"),
    ("pcm", "hfs-ui-"),
];

pub(crate) use errors::classify_error;
pub use gui::client::bootstrap_capabilities;
pub use gui::client::log_frontend_error;

pub use gui::create_view as create_editor_view;
pub use gui::EditorView;
pub use routing::EditorLink;
pub use routing::RouteLease;

/// Periodic host main-thread work: delivery pump plus clock/Undo/setDirty wrap-up.
pub fn host_main_thread_tick() -> TickPhase {
    // 1) Drain the delivery queue first: editor commands must run on this thread.
    let pump_started = std::time::Instant::now();
    crate::host::marshal::pump();
    let pump = pump_started.elapsed();
    // 2) Then host-side periodic work (clock sampling, Undo wrap-up, setDirty flush).
    let heartbeat_started = std::time::Instant::now();
    gui::client::host_heartbeat();
    let heartbeat = heartbeat_started.elapsed();
    TickPhase {
        slowest: if pump >= heartbeat {
            ("marshal_pump", pump)
        } else {
            ("heartbeat", heartbeat)
        },
        total: pump_started.elapsed(),
    }
}

/// Which phase of one host tick was slowest and by how much.
pub struct TickPhase {
    /// Slowest phase (marshal_pump / heartbeat) and its time.
    pub slowest: (&'static str, std::time::Duration),
    /// Total tick time.
    pub total: std::time::Duration,
}

/// Drains only the host-thread delivery queue (no heartbeat), for host GUI callbacks.
pub fn pump_host_thread() {
    crate::host::marshal::pump();
}

#[cfg(test)]
mod tests {
    use super::classify_error;

    /// The sweep table must cover the WebView2 profiles of both formats (including the old CLAP
    /// prefix). A missed prefix raises no error and leaves hundreds of MB per host start.
    #[test]
    fn the_temp_sweep_table_covers_both_webview_profiles() {
        assert!(
            super::TEMP_SWEEP_TARGETS.contains(&("webview", "clap-")),
            "CLAP profiles are never reclaimed: {:?}",
            super::TEMP_SWEEP_TARGETS
        );
        // The VST3 entries must not be lost when adding CLAP.
        assert!(super::TEMP_SWEEP_TARGETS.contains(&("webview", "view-")));
        assert!(super::TEMP_SWEEP_TARGETS.contains(&("pcm", "hfs-ui-")));
    }

    /// The frontend stops polling permanently on `terminal`; classifying a terminal error as
    /// `transient` would bring back the "answer a terminal error 19,056 times" defect.
    #[test]
    fn session_teardown_errors_are_terminal() {
        for error in [
            "document closed",
            "FX processor closed",
            "editor view closed or unknown",
            "editor view identity mismatch",
            "editor route changed while request queued",
            "editor route belongs to another document",
            "editor lease revoked",
            "plugin instance closed",
            "plug-in instance is not bound to an ARA document",
        ] {
            assert_eq!(
                classify_error(error),
                "terminal",
                "{error} must be terminal"
            );
        }
    }

    /// "Not connected yet" and "host refused" are temporary: a view always passes through them
    /// between component creation and binding; a terminal verdict would claim "session ended" at
    /// open.
    #[test]
    fn recoverable_conditions_stay_transient() {
        for error in [
            "FX editor not connected to its processor yet",
            "host clip changed before GUI commit; refresh required",
            "host does not provide ARA playback control",
            "invalid editor arguments",
        ] {
            assert_eq!(
                classify_error(error),
                "transient",
                "{error} must be transient"
            );
        }
    }
}

/// Pre-unload: unregisters window classes and stops the private GUI thread; refuses a normal
/// unload while windows remain.
pub fn shutdown() -> bool {
    gui::shutdown()
}

/// Pins this module in the host process: the reference count goes up permanently, so a later
/// `FreeLibrary` / `dlclose` no longer unloads its code pages. Irreversible; why it is needed
/// and why it is irreversible are in the design notes.
#[allow(unused)]
pub(crate) fn pin_module() {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::System::LibraryLoader::{
            GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
            GET_MODULE_HANDLE_EX_FLAG_PIN,
        };
        static PINNED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
        let result = PINNED.get_or_init(|| {
            let mut module = HMODULE::default();
            unsafe {
                GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                    PCWSTR(pin_module as *const () as *const u16),
                    &mut module,
                )
            }
            .map_err(|error| error.to_string())
        });
        if let Err(error) = result {
            log::warn!("[ara] could not pin the module: {error}");
        }
    }
    #[cfg(unix)]
    {
        static PINNED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
        let result = PINNED.get_or_init(|| unsafe {
            // Get this module's load path with dladdr (address of a function in this crate),
            // then reopen it with RTLD_NODELETE: refcount +1 and dlclose no longer unloads it.
            let symbol = pin_module as *const () as *const libc::c_void;
            let mut info: libc::Dl_info = std::mem::zeroed();
            if libc::dladdr(symbol, &mut info) == 0 {
                return Err("dladdr could not locate this module".to_string());
            }
            let path = std::ffi::CStr::from_ptr(info.dli_fname);
            let handle = libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_NODELETE);
            if handle.is_null() {
                return Err("dlopen(self, RTLD_NODELETE) failed".to_string());
            }
            Ok(())
        });
        if let Err(error) = result {
            log::warn!("[ara] could not pin the module: {error}");
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        // No known residency primitive on this target: unload risk during background work stays.
    }
}
