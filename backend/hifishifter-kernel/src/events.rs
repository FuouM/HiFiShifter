//! The kernel's outlet for events to the UI. The kernel does not know Tauri: hosts inject their
//! own sink and the kernel depends only on this trait.
//!
//! Design notes: docs/backend/hifishifter-kernel/events.md

use std::sync::Arc;
use std::sync::OnceLock;

/// The kernel's outlet for sending events to the UI.
pub trait EventSink: Send + Sync + 'static {
    /// Emits an event. Implementations must tolerate failure themselves: a missing UI (or a
    /// host with none) must not affect background tasks.
    fn emit(&self, event: &str, payload: serde_json::Value);
}

pub type SharedEventSink = Arc<dyn EventSink>;

/// A sink that does nothing, for hosts with no UI (plugin side, tests).
pub struct NullEventSink;

impl EventSink for NullEventSink {
    fn emit(&self, _event: &str, _payload: serde_json::Value) {}
}

/// Process-wide event sink. Kernel modules sit deep in call stacks (pitch-analysis background
/// threads, per-clip analysis threads); passing a sink down as a parameter would pollute a dozen
/// signatures. There is one host per process, so a process-wide singleton fits the fact, as with
/// [`crate::host::host`].
pub struct Events {
    inner: OnceLock<SharedEventSink>,
}

impl Events {
    /// Builds an empty sink (`const` so it can live in a `static`).
    pub const fn new() -> Self {
        Self {
            inner: OnceLock::new(),
        }
    }

    /// Installs the sink. Returns `false` if one was already installed (it is not replaced).
    pub fn install(&self, sink: SharedEventSink) -> bool {
        self.inner.set(sink).is_ok()
    }

    pub fn is_installed(&self) -> bool {
        self.inner.get().is_some()
    }

    /// Emits an event. Silently dropped when not installed (the kernel is used directly by unit
    /// tests and the plugin, which have no UI). The payload is serialized by `serde`; on a
    /// serialization failure it degrades to a `null` payload instead of dropping the event, since
    /// the event itself ("a root's pitch line was updated") matters more than its payload.
    pub fn emit<T: serde::Serialize>(&self, event: &str, payload: T) {
        if let Some(sink) = self.inner.get() {
            let value = serde_json::to_value(payload).unwrap_or(serde_json::Value::Null);
            sink.emit(event, value);
        }
    }
}

impl Default for Events {
    fn default() -> Self {
        Self::new()
    }
}

pub fn events() -> &'static Events {
    static EVENTS: Events = Events::new();
    &EVENTS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingSink {
        seen: Mutex<Vec<(String, serde_json::Value)>>,
    }

    impl EventSink for RecordingSink {
        fn emit(&self, event: &str, payload: serde_json::Value) {
            self.seen.lock().unwrap().push((event.to_string(), payload));
        }
    }

    /// Silently dropped when not installed: the kernel is used directly by tests and the plugin,
    /// which have no UI.
    #[test]
    fn an_uninstalled_outlet_drops_events_silently() {
        let events = Events::new();
        assert!(!events.is_installed());
        events.emit("some_event", serde_json::json!({"a": 1}));
    }

    /// Once installed it must forward as is, and the payload must be serializable.
    #[test]
    fn an_installed_outlet_forwards_and_serializes() {
        let events = Events::new();
        let sink = Arc::new(RecordingSink::default());
        assert!(events.install(sink.clone()));

        #[derive(serde::Serialize)]
        struct Payload {
            root_track_id: String,
        }
        events.emit(
            "pitch_orig_updated",
            Payload {
                root_track_id: "root-1".to_string(),
            },
        );

        let seen = sink.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "pitch_orig_updated");
        assert_eq!(seen[0].1["root_track_id"], "root-1");
    }
}
