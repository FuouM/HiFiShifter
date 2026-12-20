//! Capability abstraction of the undo history.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/history.md

use super::NativeHost;
use std::sync::{Arc, Weak};

/// Read-only snapshot of the host project history plus a discriminator.
pub(crate) trait HostHistory: Send + Sync {
    /// Discriminator: `"host"` = host authority stack; `"local"` = plugin-managed stack. A string
    /// (not a bool) because it is part of the cross-process contract: the frontend decides by it
    /// whether `label` is an op key (`history_op_*`) or a readable host string
    /// (`UndoHistoryPanel::labelOf`).
    fn backend(&self) -> &'static str;

    /// Reads the full history payload (`position` / depth / records).
    fn snapshot(&self, authorized: &dyn Fn() -> bool) -> Result<serde_json::Value, String>;
}

/// REAPER's native undo stack.
pub(crate) struct ProjectHistory {
    pub host: Arc<NativeHost>,
}

impl HostHistory for ProjectHistory {
    fn backend(&self) -> &'static str {
        "host"
    }

    fn snapshot(&self, authorized: &dyn Fn() -> bool) -> Result<serde_json::Value, String> {
        // `project_history` wants `&impl Fn` while the trait method is object safe (`&dyn Fn`):
        // wrap a concrete closure in place.
        let authorized = || authorized();
        self.host.project_history(&authorized)
    }
}

/// Plugin-managed undo stack (fallback when the host has none). Holds a `Weak` to avoid the
/// cycle `owner -> authority -> editor -> document -> owner`.
pub(crate) struct LocalHistory {
    pub editor: Weak<crate::editor::session::EditorSession>,
}

impl HostHistory for LocalHistory {
    fn backend(&self) -> &'static str {
        "local"
    }

    fn snapshot(&self, _authorized: &dyn Fn() -> bool) -> Result<serde_json::Value, String> {
        let editor = self
            .editor
            .upgrade()
            .ok_or("editor session closed before history snapshot")?;
        Ok(crate::editor::commands::history_state(&editor))
    }
}

/// Empty history when there is not even an edit session (read-only, depth 0). Not `None`:
/// skipping a command at a call site is a silent no-op; an honest empty stack shows "no history".
pub(crate) struct NullHistory;

impl HostHistory for NullHistory {
    fn backend(&self) -> &'static str {
        "local"
    }

    fn snapshot(&self, _authorized: &dyn Fn() -> bool) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({
            "ok": true,
            "backend": "local",
            "position": 0,
            "undoDepth": 0,
            "redoDepth": 0,
            "records": [{"label": null, "atMs": null}],
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a host undo stack the authority must be the **local** implementation, not `None`
    /// (regression: the history commands used to be silently dropped on such hosts). The document
    /// must be closed: `fixture()` registers region identity in the process-wide `region_owners()`
    /// and starts an actor thread, whose leftovers would starve later heavy tests.
    #[test]
    fn the_local_authority_answers_when_the_host_has_no_undo_stack() {
        let (model, owner, identity) = crate::test_support::fixture();
        let document = model.session();
        let editor = owner.editor_session().unwrap();
        let authority = owner.history_authority();
        assert_eq!(
            authority.backend(),
            "local",
            "无宿主撤销栈时必须退到本地权威"
        );

        let snapshot = authority.snapshot(&|| true).unwrap();
        assert_eq!(snapshot["backend"], "local");
        assert!(snapshot["records"].is_array(), "{snapshot}");
        assert_eq!(snapshot["position"], 0);
        assert_eq!(snapshot["ok"], true);

        editor.close();
        document.close();
        drop(identity);
    }

    /// With no session at all give an honest empty stack, not `None` (callers read `None` as skip).
    #[test]
    fn the_null_authority_reports_an_honest_empty_stack() {
        let authority = NullHistory;
        assert_eq!(authority.backend(), "local");
        let snapshot = authority.snapshot(&|| true).unwrap();
        assert_eq!(snapshot["undoDepth"], 0);
        assert_eq!(snapshot["redoDepth"], 0);
        assert_eq!(snapshot["backend"], "local");
    }
}
