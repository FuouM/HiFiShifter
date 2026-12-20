//! Routes kernel async events by per-document private id / source path; all live views of
//! one document share events, and nothing is broadcast across projects.
use super::session::EditorSession;
use hifishifter_plugin_core::sync::MutexExt;
use std::sync::{Arc, Mutex, OnceLock, Weak};
struct Router {
    sessions: Mutex<Vec<Weak<EditorSession>>>,
}
/// Whether a kernel event should be delivered to a session (pure predicate for unit tests).
///
/// `text` is the serialized payload, `namespace` the session's private id prefix,
/// `session_count` the number of live sessions.
fn should_route(event: &str, text: &str, namespace: &str, session_count: usize) -> bool {
    // Capture-mode root ids carry no namespace prefix (`analysis_timeline` skips id
    // rewriting without a document) and analysis events only carry `rootTrackId`, so a
    // strict namespace filter would drop every `pitch_orig_updated`.
    let is_analysis_event = matches!(
        event,
        "pitch_orig_updated"
            | "pitch_orig_analysis_started"
            | "pitch_orig_analysis_progress"
            | "dyn_orig_updated"
    );
    // Log policy is process-wide, not per document: deliver to every live editor, or
    // another window's `frontendLog` keeps using the old level (G7/G9).
    if event == "hs:log-settings-changed" {
        return true;
    }
    (is_analysis_event && session_count == 1) || text.contains(namespace)
}

impl hifishifter_kernel::events::EventSink for Router {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        let sessions = {
            let mut known = self.sessions.lock_or_recover();
            known.retain(|s| s.strong_count() > 0);
            known.iter().filter_map(Weak::upgrade).collect::<Vec<_>>()
        };
        let text = payload.to_string();
        // Analysis events: unambiguous with one session; with several, route strictly by
        // namespace, never across projects.
        let session_count = sessions.len();
        for session in sessions {
            if should_route(event, &text, &session.namespace, session_count) {
                session.emit(event, payload.clone());
            }
        }
    }
}
/// Registers a weak reference (does not extend session lifetime). The process-wide kernel
/// sink is installed once and never overrides another installed host.
pub(super) fn register(session: &Arc<EditorSession>) {
    static ROUTER: OnceLock<Arc<Router>> = OnceLock::new();
    let router = ROUTER.get_or_init(|| {
        let router = Arc::new(Router {
            sessions: Mutex::new(vec![]),
        });
        if !hifishifter_kernel::events::events().install(router.clone()) {
            crate::log_line("kernel event sink already installed; embedded routing unavailable");
        }
        router
    });
    router
        .sessions
        .lock_or_recover()
        .push(Arc::downgrade(session));
}

#[cfg(test)]
mod tests {
    use super::should_route;

    /// Capture mode: analysis-complete events must be delivered even though `rootTrackId`
    /// has no namespace prefix (otherwise the frontend never refetches the original line).
    #[test]
    fn a_capture_pitch_event_reaches_its_only_session() {
        let payload = r#"{"rootTrackId":"capture-track"}"#;
        assert!(
            should_route("pitch_orig_updated", payload, "hfs-ui-1234-1-", 1),
            "唯一的 Capture 会话必须收到自己的分析完成事件"
        );
        assert!(should_route(
            "pitch_orig_analysis_progress",
            payload,
            "hfs-ui-1234-1-",
            1
        ));
    }

    /// A log policy change reaches every session regardless of namespace.
    #[test]
    fn a_log_policy_change_reaches_every_session() {
        assert!(should_route(
            "hs:log-settings-changed",
            r#"{"verbosity":"off"}"#,
            "hfs-ui-1234-1-",
            3
        ));
    }

    #[test]
    fn ordinary_events_and_multi_session_stay_scoped() {
        let payload = r#"{"rootTrackId":"capture-track"}"#;
        assert!(!should_route(
            "plugin_host_changed",
            payload,
            "hfs-ui-1234-1-",
            1
        ));
        assert!(!should_route(
            "pitch_orig_updated",
            payload,
            "hfs-ui-1234-1-",
            2
        ));
        // ARA-mode root ids carry the prefix, so they still match exactly with many sessions.
        assert!(should_route(
            "pitch_orig_updated",
            r#"{"rootTrackId":"hfs-ui-1234-1-track"}"#,
            "hfs-ui-1234-1-",
            2
        ));
    }
}
