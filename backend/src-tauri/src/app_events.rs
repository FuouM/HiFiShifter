//! App-layer event sink, process-wide `AppHandle` holder and kernel host callbacks.
//!
//! Design notes: docs/backend/src-tauri/app_events.md

use hifishifter_kernel::events::{EventSink, SharedEventSink};
use hifishifter_kernel::host::{HostCallbacks, SharedHostCallbacks};
use std::sync::{Arc, OnceLock};
use tauri::{AppHandle, Emitter, Manager};

/// Process-wide `AppHandle`, registered once by Tauri setup.
static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
/// Process-wide kernel event sink.
static EVENT_SINK: OnceLock<SharedEventSink> = OnceLock::new();

/// Adapts `AppHandle` to the kernel's `EventSink`.
struct TauriEventSink(AppHandle);

impl EventSink for TauriEventSink {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        let _ = self.0.emit(event, payload);
    }
}

/// Called once by Tauri setup; registers the `AppHandle` and the kernel event sink.
pub fn install(handle: &AppHandle) {
    let _ = APP_HANDLE.set(handle.clone());
    let sink: SharedEventSink = Arc::new(TauriEventSink(handle.clone()));
    let _ = EVENT_SINK.set(sink.clone());
    // The kernel's own process-wide sink (`hifishifter_kernel::events::events()`).
    let _ = hifishifter_kernel::events::events().install(sink);
}

/// The app layer's own `AppHandle` accessor (windows / paths / state).
pub fn app_handle() -> Option<&'static AppHandle> {
    APP_HANDLE.get()
}

/// Kernel event sink; `AppState` holds a copy and kernel modules emit through it.
pub fn event_sink() -> Option<SharedEventSink> {
    EVENT_SINK.get().cloned()
}

// ── Kernel-to-host callbacks ────────────────────────────────────────────────

/// The app layer's implementation of the kernel host callbacks (engine commands and the
/// background-render switches); kept in a process-wide singleton, not in `AppState`.
struct AppHostCallbacks;

impl HostCallbacks for AppHostCallbacks {
    fn send_engine_command(&self, command: hifishifter_kernel::engine_command::EngineCommand) {
        // The command ends at the device layer, which hangs off `AppState`.
        if let Some(handle) = app_handle() {
            let state = handle.state::<crate::state::AppState>();
            state.audio_engine.send(command);
        }
    }

    fn auto_background_render_enabled(&self) -> bool {
        crate::render_scheduler::RENDER_SCHEDULER
            .auto_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn take_pitch_pending_flag(&self) -> bool {
        // Read-and-clear must be one atomic op, or it is consumed twice (two re-renders).
        crate::render_scheduler::RENDER_SCHEDULER
            .pitch_pending
            .swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    fn request_background_render(&self) {
        if let Some(handle) = app_handle() {
            let _ = crate::render_scheduler::request_render(handle);
        }
    }
}

/// Installs the kernel host callbacks. Called once by Tauri setup, after [`install`].
pub fn install_host_callbacks() -> bool {
    let callbacks: SharedHostCallbacks = Arc::new(AppHostCallbacks);
    hifishifter_kernel::host::host().install(callbacks)
}
