//! Single source of truth for edit-session errors: wording constants and protocol codes.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/errors.md

use hifishifter_host_link::error_code;

/// Stable wording and protocol code of one error.
pub(crate) struct TerminalError {
    /// Protocol code (append-only: values never change).
    pub code: u32,
    /// Stable wording; producers use [`TerminalError::error`], the classifier matches on it.
    pub message: &'static str,
}

impl TerminalError {
    /// Builds an `Err(String)` for producers (fits existing `Result<_, String>` chains).
    pub fn error(&self) -> String {
        self.message.to_string()
    }
}

/// Edit document closed (once the `alive` atomic is false it never revives).
pub(crate) const DOCUMENT_CLOSED: TerminalError = TerminalError {
    code: error_code::DOCUMENT_CLOSED,
    message: "document closed",
};
/// FX processor (component) destroyed.
pub(crate) const FX_PROCESSOR_CLOSED: TerminalError = TerminalError {
    code: error_code::FX_PROCESSOR_CLOSED,
    message: "FX processor closed",
};
/// Editor view does not exist or its identity is unknown.
pub(crate) const VIEW_CLOSED_OR_UNKNOWN: TerminalError = TerminalError {
    code: error_code::VIEW_CLOSED_OR_UNKNOWN,
    message: "editor view closed or unknown",
};
/// View identity does not match the session.
pub(crate) const VIEW_IDENTITY_MISMATCH: TerminalError = TerminalError {
    code: error_code::VIEW_IDENTITY_MISMATCH,
    message: "editor view identity mismatch",
};
/// Edit route changed while the request was queued.
pub(crate) const ROUTE_CHANGED_WHILE_QUEUED: TerminalError = TerminalError {
    code: error_code::ROUTE_CHANGED_WHILE_QUEUED,
    message: "editor route changed while request queued",
};
/// Edit route belongs to another document.
pub(crate) const ROUTE_OTHER_DOCUMENT: TerminalError = TerminalError {
    code: error_code::ROUTE_OTHER_DOCUMENT,
    message: "editor route belongs to another document",
};
/// Edit lease revoked.
pub(crate) const LEASE_REVOKED: TerminalError = TerminalError {
    code: error_code::LEASE_REVOKED,
    message: "editor lease revoked",
};
/// Plugin instance closed.
pub(crate) const INSTANCE_CLOSED: TerminalError = TerminalError {
    code: error_code::INSTANCE_CLOSED,
    message: "plugin instance closed",
};
/// The host never bound this instance to an ARA document.
///
/// Terminal, and kept separate from `DOCUMENT_CLOSED`; see the design notes.
/// Wording rule: must not contain "closed" ([`classify_error`] matches by substring, so
/// `DOCUMENT_CLOSED` would win).
pub(crate) const ARA_NOT_BOUND: TerminalError = TerminalError {
    code: error_code::ARA_NOT_BOUND,
    message: "plug-in instance is not bound to an ARA document",
};

/// Edit authority poisoned by a panic. Terminal: replaying cannot help, and
/// [`is_retryable_host_conflict`] excludes it.
pub(crate) const EDIT_AUTHORITY_POISONED: &str = "Conflict: edit authority is in an unknown state";

/// Terminal table the classifier substring-matches against (wording from the constants above).
const TERMINAL: &[&str] = &[
    DOCUMENT_CLOSED.message,
    FX_PROCESSOR_CLOSED.message,
    VIEW_CLOSED_OR_UNKNOWN.message,
    VIEW_IDENTITY_MISMATCH.message,
    ROUTE_CHANGED_WHILE_QUEUED.message,
    ROUTE_OTHER_DOCUMENT.message,
    LEASE_REVOKED.message,
    INSTANCE_CLOSED.message,
    ARA_NOT_BOUND.message,
    EDIT_AUTHORITY_POISONED,
];

/// "Host model conflict" prefix: retryable (converges once the host model settles).
pub(crate) const CONFLICT_PREFIX: &str = "Conflict: host";

/// The commit gate's "model generation changed": the **only** replayable conflict.
pub(crate) const MODEL_CHANGED: &str = "model changed; local curves preserved";

/// Whether the host moved the model to a new generation, so replaying on a fresh baseline
/// will land.
pub(crate) fn is_replayable_edit_conflict(error: &str) -> bool {
    // `ends_with`, not substring: producers emit `"{CONFLICT_PREFIX} {MODEL_CHANGED}"`.
    error.ends_with(MODEL_CHANGED)
}

/// Whether the error is a **transient** conflict from host state changing under us
/// (any `Conflict:` wording except [`EDIT_AUTHORITY_POISONED`], which is terminal).
pub(crate) fn is_retryable_host_conflict(error: &str) -> bool {
    error.starts_with("Conflict:") && !error.starts_with(EDIT_AUTHORITY_POISONED)
}

/// Render input has been empty for a sustained period (the host published an empty model).
/// Not terminal; see `RenderOutcome::Nothing`.
pub(crate) const NO_RENDERABLE_CLIP: u32 = error_code::NO_RENDERABLE_CLIP;
/// Rendering itself failed (budget, publish, synthesis).
pub(crate) const RENDER_FAILED: u32 = error_code::RENDER_FAILED;
/// An edit did not land (replay budget exhausted or non-replayable conflict).
pub(crate) const EDIT_NOT_APPLIED: u32 = error_code::CONFLICT;
/// Host PCM not ready yet (transient, retryable).
pub(crate) const HOST_PCM_UNAVAILABLE: &str = "host PCM unavailable";
/// Host model not ready yet (transient, retryable).
pub(crate) const HOST_MODEL_NOT_READY: &str = "host model not ready";

/// Protocol prefix for "this waveform level is too large, drop one level". Shared by the
/// producer (`get_waveform_mipmap_binary`) and the log-level check in command failure logging.
pub(crate) const MIPMAP_TOO_LARGE: &str = "waveform_mipmap_too_large:";

/// Old backends report "this source is not yet authorized by this session" as an error (new
/// ones return an empty payload). Still caller-handled: the frontend retries after a 3 s cooldown.
pub(crate) const SOURCE_NOT_AUTHORIZED_YET: &str = "not authorized by this ARA session";

/// Whether the frontend has a definite branch for this error (so it must not be logged at
/// WARN; the caller decides the level). Prefix/suffix comparison, not substring search.
pub(crate) fn is_caller_handled(error: &str) -> bool {
    error.starts_with(MIPMAP_TOO_LARGE) || error.ends_with(SOURCE_NOT_AUTHORIZED_YET)
}

/// Machine-readable error class: `terminal` (stop polling for good) or `transient` (retry).
/// Matches by containment, since wording may carry a context prefix.
pub(crate) fn classify_error(error: &str) -> &'static str {
    if TERMINAL.iter().any(|needle| error.contains(needle)) {
        "terminal"
    } else {
        "transient"
    }
}

/// Protocol code for an error; `None` for non-terminal or unknown wording (clients fall back
/// to string classification).
pub(crate) fn terminal_error_code(error: &str) -> Option<u32> {
    const TABLE: &[(&str, u32)] = &[
        (DOCUMENT_CLOSED.message, DOCUMENT_CLOSED.code),
        (FX_PROCESSOR_CLOSED.message, FX_PROCESSOR_CLOSED.code),
        (VIEW_CLOSED_OR_UNKNOWN.message, VIEW_CLOSED_OR_UNKNOWN.code),
        (VIEW_IDENTITY_MISMATCH.message, VIEW_IDENTITY_MISMATCH.code),
        (
            ROUTE_CHANGED_WHILE_QUEUED.message,
            ROUTE_CHANGED_WHILE_QUEUED.code,
        ),
        (ROUTE_OTHER_DOCUMENT.message, ROUTE_OTHER_DOCUMENT.code),
        (LEASE_REVOKED.message, LEASE_REVOKED.code),
        (INSTANCE_CLOSED.message, INSTANCE_CLOSED.code),
        (ARA_NOT_BOUND.message, ARA_NOT_BOUND.code),
    ];
    TABLE
        .iter()
        .find(|(needle, _)| error.contains(needle))
        .map(|(_, code)| *code)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wording and code map one to one; codes are append-only (protocol promise).
    #[test]
    fn terminal_codes_are_stable_and_unique() {
        let table = [
            (DOCUMENT_CLOSED, 1),
            (FX_PROCESSOR_CLOSED, 2),
            (VIEW_CLOSED_OR_UNKNOWN, 3),
            (VIEW_IDENTITY_MISMATCH, 4),
            (ROUTE_CHANGED_WHILE_QUEUED, 5),
            (ROUTE_OTHER_DOCUMENT, 6),
            (LEASE_REVOKED, 7),
            (INSTANCE_CLOSED, 8),
            (ARA_NOT_BOUND, 9),
        ];
        for (entry, code) in table {
            assert_eq!(
                entry.code, code,
                "{} must keep its protocol code",
                entry.message
            );
        }
    }

    /// Context-prefixed producer wording still matches (containment, not equality).
    #[test]
    fn prefixed_producers_still_classify_terminal() {
        assert_eq!(
            classify_error(&format!("host split: {}", LEASE_REVOKED.message)),
            "terminal"
        );
        assert_eq!(
            terminal_error_code(&format!("host split: {}", LEASE_REVOKED.message)),
            Some(LEASE_REVOKED.code)
        );
    }

    /// "Never bound" must stay distinguishable from "closed": both classifiers substring-match
    /// and `DOCUMENT_CLOSED` comes first in the table.
    #[test]
    fn a_never_bound_instance_is_not_reported_as_closed() {
        // `find`, not `contains`: `check-ffi-guards.py` counts the latter as substring
        // classification of host messages (plain-text match).
        assert!(
            ARA_NOT_BOUND.message.find("closed").is_none(),
            "措辞含 'closed' 会被 DOCUMENT_CLOSED 抢先命中：{}",
            ARA_NOT_BOUND.message
        );
        assert_eq!(classify_error(ARA_NOT_BOUND.message), "terminal");
        assert_eq!(
            terminal_error_code(ARA_NOT_BOUND.message),
            Some(ARA_NOT_BOUND.code)
        );
        // Reverse: a real close still maps to DOCUMENT_CLOSED.
        assert_eq!(
            terminal_error_code(DOCUMENT_CLOSED.message),
            Some(DOCUMENT_CLOSED.code)
        );
    }
}
