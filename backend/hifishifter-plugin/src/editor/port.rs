//! The single entry for page commands: every format shell sends commands into the shared edit
//! session through it.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/port.md

use crate::editor::session::{EditorSession, UiRequest, UiSink};
use crate::render::extension::ExtensionOwner;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Upper bound for waiting on a command receipt; shorter than the frontend `commandTimeoutMs`
/// so the plugin times out first and the page gets a deterministic error.
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// Command port of one editor view.
pub struct EditorPort {
    owner: Arc<ExtensionOwner>,
    sink: UiSink,
    replies: Mutex<Receiver<Value>>,
    events: Mutex<Receiver<Value>>,
    next_id: AtomicU64,
}

impl EditorPort {
    /// Creates a port for a view; `view_id` appears in every event and receipt so the page can
    /// drop messages of other views.
    pub fn new(owner: Arc<ExtensionOwner>, view_id: &str) -> Self {
        let (reply, replies) = mpsc::channel();
        let (events, event_receiver) = mpsc::sync_channel(256);
        Self {
            owner,
            sink: UiSink {
                view_id: view_id.to_owned(),
                reply,
                events,
                closed: Arc::new(AtomicBool::new(false)),
            },
            replies: Mutex::new(replies),
            events: Mutex::new(event_receiver),
            next_id: AtomicU64::new(1),
        }
    }

    /// Whether this port is bound to a live document now. Callers ask first: the Capture form has
    /// no ARA document, and the shell must tell "no edit backend" from "command failed".
    pub fn is_bound(&self) -> bool {
        self.owner.is_ara_bound()
    }

    /// Sends one command into the shared edit session and waits for the receipt. Returns the
    /// command's return value (the shell wraps the envelope); errors are directly displayable
    /// strings from the same `dispatch`.
    pub fn request(&self, command: &str, args: Value) -> Result<Value, String> {
        // Capture commands are caught here: all their state is on `ExtensionOwner`, which session
        // dispatch (`EditorSession`) cannot reach; VST3 uses the same `capture::commands::handle`.
        if crate::capture::commands::is_capture_command(command) {
            return crate::capture::commands::handle(&self.owner, command, &args);
        }
        let session: Arc<EditorSession> = self.owner.editor_session()?;
        let id = self.next_id.fetch_add(1, Ordering::AcqRel);
        session.enqueue(UiRequest {
            id,
            command: command.to_owned(),
            args,
            sink: self.sink.clone(),
            link: None,
        })?;
        let replies = self
            .replies
            .lock()
            .map_err(|_| "editor reply channel poisoned")?;
        loop {
            let reply = replies
                .recv_timeout(REPLY_TIMEOUT)
                .map_err(|_| format!("editor command {command} timed out"))?;
            // Filter by id: several commands can be in flight on one view and receipts may arrive
            // in any order; taking another's receipt would return another command's result.
            if reply.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            return if reply.get("ok").and_then(Value::as_bool) == Some(true) {
                Ok(reply.get("value").cloned().unwrap_or(Value::Null))
            } else {
                Err(reply
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("editor command failed")
                    .to_owned())
            };
        }
    }

    /// Wraps a page request into the receipt of the page protocol. The envelope lives here too:
    /// how a command runs and what the receipt looks like are two ends of one contract, and
    /// per-shell envelopes would drift. Embedded views use the same shape in `gui::client`.
    pub fn reply(&self, request: &Value) -> Value {
        let id = request.get("id").and_then(Value::as_u64).unwrap_or(0);
        let command = request.get("command").and_then(Value::as_str).unwrap_or("");
        let args = request.get("args").cloned().unwrap_or(Value::Null);
        match self.request(command, args) {
            Ok(value) => serde_json::json!({
                "version": 1,
                "viewId": self.sink.view_id,
                "id": id,
                "ok": true,
                "value": value,
            }),
            Err(error) => serde_json::json!({
                "version": 1,
                "viewId": self.sink.view_id,
                "id": id,
                "ok": false,
                "error": error,
                "errorKind": "transient",
                "errorCode": null,
            }),
        }
    }

    /// Takes the page events waiting for this view (analysis progress, render state, ...). Polled
    /// rather than called back: the shell must deliver on its own thread (WebView2
    /// `PostWebMessageAsJson` has thread affinity) while the session produces events on the actor
    /// thread.
    pub fn poll_events(&self) -> Vec<Value> {
        let events = match self.events.lock() {
            Ok(events) => events,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut drained = Vec::new();
        while let Ok(event) = events.try_recv() {
            drained.push(event);
        }
        drained
    }

    /// Closes the port: later events are dropped so the page never sees messages of a gone view.
    pub fn close(&self) {
        self.sink.closed.store(true, Ordering::Release);
    }
}

impl Drop for EditorPort {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_store::test_support::{exclusive, reset};

    fn port() -> EditorPort {
        EditorPort::new(
            std::sync::Arc::new(crate::render::extension::ExtensionOwner::default()),
            "v",
        )
    }

    fn call(port: &EditorPort, command: &str, args: Value) -> Value {
        port.reply(&serde_json::json!({
            "version": 1,
            "viewId": "v",
            "id": 1,
            "command": command,
            "args": args,
        }))
    }

    /// Invariant: UI settings and frontend preferences land in the shared `settings_store`, not a
    /// table of the shell. (The CLAP shell once answered `ui_kv_*` from an in-process map, so
    /// toggles had no effect and language/theme were lost.) Goes through `EditorPort::reply` and
    /// asserts the shared storage changed, not that the receipt looks successful.
    #[test]
    fn ui_settings_and_prefs_are_served_by_the_shared_store() {
        let _serial = exclusive();
        reset();
        let port = port();

        let reply = call(
            &port,
            "save_ui_settings",
            serde_json::json!({ "settings": { "lockParamLines": false } }),
        );
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["value"]["lockParamLines"], false, "{reply}");
        assert!(
            !crate::settings_store::lock_param_lines(),
            "锁定参数线的开关必须真的改到共享设置"
        );

        let reply = call(&port, "get_ui_settings", Value::Null);
        assert_eq!(reply["value"]["lockParamLines"], false, "{reply}");

        let reply = call(
            &port,
            "ui_kv_put",
            serde_json::json!({ "patch": { "hifishifter.locale": "zh-CN" } }),
        );
        assert_eq!(reply["value"]["hifishifter.locale"], "zh-CN", "{reply}");
        let reply = call(&port, "ui_kv_dump", Value::Null);
        assert_eq!(reply["value"]["hifishifter.locale"], "zh-CN", "{reply}");
        let reply = call(
            &port,
            "ui_kv_delete",
            serde_json::json!({ "keys": ["hifishifter.locale"] }),
        );
        assert!(
            reply["value"].get("hifishifter.locale").is_none(),
            "{reply}"
        );
    }

    /// A session command must answer in the receipt envelope; a view without backend must fail
    /// at once instead of hanging to the timeout.
    #[test]
    fn a_session_command_answers_in_the_page_envelope() {
        let port = port();
        let reply = call(&port, "plugin_get_apply_state", Value::Null);
        assert_eq!(reply["version"], 1);
        assert_eq!(reply["viewId"], "v");
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["ok"], true, "{reply}");
    }
}
