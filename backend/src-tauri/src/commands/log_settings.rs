//! Log verbosity commands (standalone app side).
//!
//! Kept apart from `commands/diagnostics.rs`: the four-level menu is a user setting, not a
//! diagnostics export. This layer only forwards to the kernel policy; the plugin side
//! (`editor/commands.rs`) exposes identical commands. `get_log_settings` stays usable at
//! the "off" level (read-only, writes no log) so the user can switch back.

use hifishifter_kernel::log_policy::{self, LogVerbosity, PolicySource};
use serde_json::{json, Value};

/// Aggregate the current policy, destination, health and read-only file list into the
/// frontend's single `LogSettingsView`.
///
/// Mirrored field by field in `frontend/src/services/api/logSettings.ts`; both hosts call the
/// same `view()` so the app and plugin never assemble separate JSON.
pub fn view(override_error: Option<&str>) -> Value {
    let policy = log_policy::policy();
    let (files, total_bytes) = crate::logging::log_file_stats();
    let log_file = crate::logging::log_file().map(|p| p.to_string_lossy().into_owned());
    let log_dir = crate::logging::log_dir().map(|p| p.to_string_lossy().into_owned());
    let overridden = log_policy::overridden();
    let changes: Vec<Value> = log_policy::change_log()
        .into_iter()
        .map(|change| {
            json!({
                "at": change.at,
                "from": change.from.as_str(),
                "to": change.to.as_str(),
                "source": change.source,
            })
        })
        .collect();
    let mut out = json!({
        "ok": override_error.is_none(),
        "verbosity": policy.verbosity.as_str(),
        "persistedVerbosity": hifishifter_kernel::log_settings::load_or_default().verbosity.as_str(),
        "source": log_policy::source().as_str(),
        "overridden": overridden,
        "overrideHint": log_policy::override_hint(),
        "fileEnabled": policy.file_enabled,
        "fileWritable": policy.file_enabled && crate::logging::log_file().is_some(),
        "loggingHealthy": log_policy::logging_healthy(),
        "hostLoggerOwned": log_policy::host_logger_owned(),
        "lastError": log_policy::last_error().or_else(|| override_error.map(str::to_owned)),
        "logDir": log_dir,
        "logFile": log_file,
        "sessionId": log_policy::session_id(),
        "files": files.into_iter().map(|(name, bytes, modified_at)| json!({
            "name": name,
            "bytes": bytes,
            "modifiedAt": modified_at,
        })).collect::<Vec<_>>(),
        "totalBytes": total_bytes,
        "maxFileBytes": policy.max_file_bytes,
        "maxFiles": policy.max_files,
        "policyVersion": hifishifter_kernel::log_policy::POLICY_VERSION,
        "recentChanges": changes,
    });
    if let Some(error) = override_error {
        out["error"] = json!(error);
    }
    out
}

/// Read-only: fetched once when the help menu mounts, then synced via `hs:log-settings-changed`.
pub(super) fn get_log_settings() -> Value {
    // Flush the tee buffer before a diagnostics export, or the latest errors are missing.
    let _ = crate::logging::flush_logs();
    view(None)
}

/// Write: parse level, reject startup override, persist + hot-switch, self-check line, broadcast.
pub(super) fn set_log_settings(verbosity: String) -> Value {
    let Some(level) = LogVerbosity::parse(&verbosity) else {
        return view(Some(&format!("invalid log verbosity: {verbosity}")));
    };
    if log_policy::overridden() {
        return view(Some(
            "log verbosity is controlled by a startup argument or environment variable",
        ));
    }
    if !log_policy::apply(level, PolicySource::Persisted) {
        return view(Some("failed to save log settings"));
    }
    let payload = view(None);
    emit_changed(&payload);
    payload
}

/// Main and satellite windows share one policy: the broadcast keeps both `frontendLog`s in sync.
fn emit_changed(payload: &Value) {
    if let Some(handle) = crate::app_events::app_handle() {
        use tauri::Emitter;
        let _ = handle.emit("hs:log-settings-changed", payload.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_verbosity_is_a_structured_failure() {
        let value = view(Some("invalid log verbosity: loud"));
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"], "invalid log verbosity: loud");
    }

    #[test]
    fn the_view_never_omits_the_status_fields() {
        let value = view(None);
        for key in [
            "verbosity",
            "persistedVerbosity",
            "source",
            "overridden",
            "fileEnabled",
            "loggingHealthy",
            "hostLoggerOwned",
            "policyVersion",
            "recentChanges",
            "files",
            "totalBytes",
        ] {
            assert!(!value[key].is_null(), "missing {key}");
        }
    }
}
