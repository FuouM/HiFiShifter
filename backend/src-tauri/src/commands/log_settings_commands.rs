// Command wrappers split out of the `commands.rs` facade; logic stays in commands/log_settings.rs.
use super::*;

#[tauri::command(rename_all = "camelCase")]
pub fn get_log_settings() -> serde_json::Value {
    common::guard_command(
        "get_log_settings",
        serde_json::json!({ "ok": false, "error": "panic in command: get_log_settings" }),
        log_settings::get_log_settings,
    )
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_log_settings(verbosity: String) -> serde_json::Value {
    common::guard_command(
        "set_log_settings",
        serde_json::json!({ "ok": false, "error": "panic in command: set_log_settings" }),
        || log_settings::set_log_settings(verbosity),
    )
}
