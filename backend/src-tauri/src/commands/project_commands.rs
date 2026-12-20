// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/project.rs.
use super::*;
use crate::state::AppState;
use tauri::{Manager, State, Window};

#[tauri::command(rename_all = "camelCase")]
pub fn close_window(window: Window) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "close_window",
            serde_json::json!({ "ok": false, "error": "panic in command: close_window" }),
            || project::close_window(window),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_project_meta(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::ProjectMetaPayload {
    common::guarded("get_project_meta", || project::get_project_meta(state))
}

#[tauri::command(rename_all = "camelCase")]
pub fn new_project(
    state: State<'_, AppState>,
    window: Window,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "new_project",
            common::timeline_error_payload("panic in command: new_project"),
            || project::new_project(state, window),
        )
    }
}

// System file dialogs block; a sync command would stall the WebView IPC thread while the
// dialog is modal (see docs/backend/src-tauri/commands/project_commands.md). The panic guard
// moves inside the blocking task; semantics are unchanged.
#[tauri::command(rename_all = "camelCase")]
pub async fn open_project_dialog(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        common::guard_command(
            "open_project_dialog",
            serde_json::json!({ "ok": false, "error": "panic in command: open_project_dialog" }),
            || project::open_project_dialog(&app),
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("open_project_dialog task failed: {error}") })
    })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn open_project(
    app: tauri::AppHandle,
    window: Window,
    project_path: String,
    force: Option<bool>,
) -> hifishifter_kernel::models::OpenProjectPayload {
    // Opening reads and fully parses the project, probes every take and restores history (tens
    // of MB / long undo stacks): offload to the blocking pool, like save_project_to_path.
    let fallback_app = app.clone();
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        project::open_project(state, window, project_path, force)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => {
            // Blocking task panicked: keep the existing failure semantics (return the CURRENT
            // timeline + error) so the frontend keeps the open project.
            let state: State<'_, AppState> = fallback_app.state();
            let mut timeline = core::get_timeline_state(state);
            timeline.ok = false;
            hifishifter_kernel::models::OpenProjectPayload {
                timeline,
                error: Some(format!("open project task failed: {error}")),
                project_version_too_new: None,
                project_file_version: None,
                current_project_file_version: None,
            }
        }
    }
}

/// Writes the notebook content as one undoable step (consecutive writes merge by history
/// structure in the backend).
#[tauri::command(rename_all = "camelCase")]
pub fn set_project_notes(state: State<'_, AppState>, notes_markdown: String) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_project_notes",
            serde_json::json!({ "ok": false, "error": "panic in command: set_project_notes" }),
            || project::set_project_notes(state, notes_markdown),
        )
    }
}

/// Plain save (Ctrl+S / menu). Falls back to the "save as" dialog when there is no path.
/// Async + blocking pool: see docs/backend/src-tauri/commands/project_commands.md.
#[tauri::command(rename_all = "camelCase")]
pub async fn save_project(
    app: tauri::AppHandle,
    window: Window,
    notes_markdown: Option<String>,
) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        project::save_project(&app, state, window, notes_markdown)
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

/// Lists the project library (mobile "open project" entry). No `spawn_blocking` (it reads
/// directory metadata only) but still panic-guarded; see
/// docs/backend/src-tauri/commands/project_commands.md.
#[tauri::command(rename_all = "camelCase")]
pub fn list_projects(app: tauri::AppHandle) -> serde_json::Value {
    common::guard_json_command("list_projects", || {
        let state: State<'_, AppState> = app.state();
        project::list_projects(&app, state)
    })
}
