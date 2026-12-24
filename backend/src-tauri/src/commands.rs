// Command facade. Only three things live here:
// - module declarations (logic in `commands/*.rs`, wrappers in `commands/*_commands.rs`);
// - `host_link_*` glue forwarding straight to `crate::link_bridge`;
// - `generate_handler!` registration happens in `lib.rs`; command names are the public contract.

/// Defines a synchronous Tauri command whose body runs under the panic guard, naming the
/// command once (refactor plan item T5).
///
/// ```ignore
/// command! {
///     /// Docs.
///     pub fn get_midi_tracks(state: State<'_, AppState>, midi_path: String) -> serde_json::Value {
///         midi::get_midi_tracks(state.inner(), midi_path)
///     }
/// }
/// ```
///
/// expands to `#[tauri::command(rename_all = "camelCase")] pub fn get_midi_tracks(...)` whose
/// body is `common::guarded("get_midi_tracks", || { ... })`: the guard name comes from the
/// identifier and the panic fallback from the return type (`common::PanicFallback`). Argument
/// names and order are copied through unchanged (IPC wire). Registration stays in
/// `generate_handler!` in lib.rs; `check-command-args.py` and `check-main-thread-work.py` read
/// both this form and the plain attribute form.
macro_rules! command {
    (
        $(#[$meta:meta])*
        $vis:vis fn $name:ident ( $( $arg:ident : $ty:ty ),* $(,)? ) -> $ret:ty $body:block
    ) => {
        $(#[$meta])*
        #[tauri::command(rename_all = "camelCase")]
        $vis fn $name( $( $arg : $ty ),* ) -> $ret {
            common::guarded(stringify!($name), || $body)
        }
    };
}

/// Host link: open the **workspace** exported by a host as an editable project.
///
/// Runs on the blocking pool (audio file I/O must stay off the WebView message pump).
/// Why there is no "connection": docs/backend/src-tauri/commands.md
#[tauri::command]
pub async fn host_link_list(directory: Option<String>) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || crate::link_bridge::list(directory))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn host_link_open(
    app: tauri::AppHandle,
    directory: String,
    force: bool,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || crate::link_bridge::open(&app, directory, force))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn host_link_refresh(
    app: tauri::AppHandle,
    force: bool,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || crate::link_bridge::refresh(&app, force))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn host_link_submit(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || crate::link_bridge::submit(&app))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn host_link_release(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || Ok(crate::link_bridge::release(&app)))
        .await
        .map_err(|e| e.to_string())?
}

/// Convert-range selection is defined by the shared editor kernel; the standalone app
/// command shape is unchanged.
pub use hifishifter_kernel::editor::ConvertRange;

mod cache;
pub(crate) mod channel_scan;
pub(crate) mod clipboard;
mod common;
mod core;
mod diagnostics;
mod dialogs;
mod file_browser;
mod json_export;
mod log_settings;
mod midi;
pub(crate) mod naming;
pub mod render_stats;
// MIDI export lives in the kernel (`hifishifter_kernel::midi_export`) so the ARA plugin
// side shares one implementation.
pub(crate) use hifishifter_kernel::midi_export;
mod formant;
pub(crate) mod gain_preview;
mod notebook;
mod onnx_status;
mod param_blocks;
mod syllable;
// Multi-selection frame window moved into the kernel (`hifishifter_kernel::editor::selection`)
// so MIDI import shares it with the ARA plugin. The alias keeps the old module path.
pub(crate) use hifishifter_kernel::editor::selection as param_selection_window;
mod params;
// GUI-less regression tests call the same parameter command implementation directly,
// avoiding a faked Tauri State or a replaced write path.
mod pitch_cache;
mod pitch_progress;
pub(crate) mod playback;
mod processor_caps;
pub(crate) mod project;
pub(crate) mod project_import;
pub(crate) mod project_save_commands;
mod reaper;
mod reaper_clipboard;
mod recording;
pub(crate) mod render_cancel;
pub(crate) mod render_summary;
pub(crate) mod silence;
mod synth;
mod timeline;
mod timeline_clipboard;
mod ui_settings;
pub(crate) mod undo_history_file;
mod vocalshifter;
mod vocalshifter_clipboard;
mod voicebank;
mod vslib_status;
mod waveform;

use tauri::Manager;

// Command wrappers live in `commands/<domain>_commands.rs`.
pub(crate) mod cache_commands;
pub(crate) mod core_commands;
pub(crate) mod diagnostics_commands;
pub(crate) mod dialogs_commands;
pub(crate) mod file_browser_commands;
pub(crate) mod formant_commands;
pub(crate) mod log_settings_commands;
pub(crate) mod midi_commands;
pub(crate) mod midi_export_commands;
pub(crate) mod notebook_commands;
pub(crate) mod onnx_status_commands;
pub(crate) mod params_commands;
pub(crate) mod pitch_progress_commands;
pub(crate) mod playback_commands;
pub(crate) mod processor_caps_commands;
pub(crate) mod project_commands;
pub(crate) mod reaper_commands;
pub(crate) mod recording_commands;
pub(crate) mod surface_commands;
pub(crate) mod syllable_commands;
pub(crate) mod synth_commands;
pub(crate) mod timeline_clipboard_commands;
pub(crate) mod timeline_commands;
pub(crate) mod ui_settings_commands;
pub(crate) mod vocalshifter_commands;
pub(crate) mod voicebank_commands;
pub(crate) mod waveform_commands;

#[tauri::command]
pub fn get_mcp_status(app: tauri::AppHandle) -> serde_json::Value {
    common::guard_json_command("get_mcp_status", || {
        app.state::<crate::mcp::McpControl>().status()
    })
}

#[tauri::command]
pub fn set_mcp_enabled(app: tauri::AppHandle, enabled: bool) -> serde_json::Value {
    common::guard_json_command("set_mcp_enabled", || crate::mcp::set_enabled(&app, enabled))
}

#[tauri::command]
pub fn test_mcp_connection(app: tauri::AppHandle) -> serde_json::Value {
    common::guard_json_command("test_mcp_connection", || crate::mcp::test_connection(&app))
}

#[tauri::command]
pub fn get_mcp_guide_info(app: tauri::AppHandle) -> serde_json::Value {
    common::guard_json_command("get_mcp_guide_info", || crate::mcp::guide_info(&app))
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_mcp_permissions(
    app: tauri::AppHandle,
    edit_project: Option<bool>,
    control_ui: Option<bool>,
    allow_overwrite: Option<bool>,
    file_roots: Option<Vec<String>>,
) -> serde_json::Value {
    common::guard_json_command("set_mcp_permissions", || {
        crate::mcp::update_permissions(&app, edit_project, control_ui, allow_overwrite, file_roots)
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_mcp_preferences(
    app: tauri::AppHandle,
    token_enabled: Option<bool>,
    start_on_launch: Option<bool>,
    preferred_port: Option<u16>,
) -> serde_json::Value {
    common::guard_json_command("set_mcp_preferences", || {
        crate::mcp::update_preferences(&app, token_enabled, start_on_launch, preferred_port)
    })
}

#[tauri::command]
pub async fn get_mcp_view(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || crate::mcp::refresh_view(&app))
        .await
        .unwrap_or_else(|error| serde_json::json!({"ok":false,"message":error.to_string()}))
}

#[tauri::command]
pub fn acknowledge_mcp_view(app: tauri::AppHandle, revision: String) -> serde_json::Value {
    common::guard_json_command("acknowledge_mcp_view", || {
        crate::mcp::acknowledge_view(&app, revision)
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn reply_mcp_view(
    app: tauri::AppHandle,
    request_id: String,
    result: serde_json::Value,
) -> serde_json::Value {
    common::guard_json_command("reply_mcp_view", || {
        crate::mcp::reply_view(&app, request_id, result)
    })
}

// This is used by the window close handler (crate-internal), not a tauri command.
// pub(crate) use project::save_project_to_path_inner;
