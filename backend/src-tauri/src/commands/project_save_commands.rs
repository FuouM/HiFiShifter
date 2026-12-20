//! Project save command entry points (split out of commands.rs to keep the facade small).

use tauri::{Manager, State, Window};

use crate::state::AppState;

use super::{common, project};

/// "Save as": a missing `format` = all-format dialog (save / save as); when given, only that
/// format's filter.
#[tauri::command(rename_all = "camelCase")]
pub async fn save_project_as(
    app: tauri::AppHandle,
    window: Window,
    notes_markdown: Option<String>,
    format: Option<String>,
) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        project::save_project_as(&app, state, window, format, notes_markdown)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => serde_json::json!({
            "ok": false,
            "error": format!("Failed to join save-as task: {error}"),
        }),
    }
}

/// Only opens the native save dialog.
///
/// A missing `format` lists every savable format (plain save / save as); when given, only that
/// format's filter. Async because the dialog blocks; see
/// docs/backend/src-tauri/commands/project_commands.md.
#[tauri::command(rename_all = "camelCase")]
pub async fn pick_project_save_path(
    app: tauri::AppHandle,
    format: Option<String>,
    default_name: Option<String>,
) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        common::guard_command(
            "pick_project_save_path",
            serde_json::json!({ "ok": false, "error": "panic in command: pick_project_save_path" }),
            || project::pick_project_save_path(&app, state, format, default_name),
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("pick_project_save_path task failed: {error}") })
    })
}

/// Saves to the given path (with version-conflict detection); force=true means the user
/// confirmed the overwrite.
#[tauri::command(rename_all = "camelCase")]
pub async fn save_project_to_path(
    app: tauri::AppHandle,
    window: Window,
    project_path: String,
    notes_markdown: Option<String>,
    force: Option<bool>,
    format: Option<String>,
) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        project::save_project_to_path(state, window, project_path, notes_markdown, force, format)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => serde_json::json!({
            "ok": false,
            "error": format!("Failed to join save task: {error}"),
        }),
    }
}
