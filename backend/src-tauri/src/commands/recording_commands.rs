// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/recording.rs.
use super::*;
use crate::state::AppState;
use tauri::{Manager, State, Window};

#[tauri::command(rename_all = "camelCase")]
pub fn get_recording_settings(
    state: State<'_, AppState>,
) -> hifishifter_kernel::config::RecordingSettings {
    common::guarded("get_recording_settings", || {
        recording::get_recording_settings(state)
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn save_recording_settings(
    state: State<'_, AppState>,
    settings: hifishifter_kernel::config::RecordingSettings,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "save_recording_settings",
            serde_json::json!({ "ok": false, "error": "panic in command: save_recording_settings" }),
            || recording::save_recording_settings(state, settings),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_recording_devices() -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "get_recording_devices",
            serde_json::json!({ "ok": false, "error": "panic in command: get_recording_devices" }),
            recording::get_recording_devices,
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_recording_apps() -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "get_recording_apps",
            serde_json::json!({ "ok": false, "error": "panic in command: get_recording_apps" }),
            recording::get_recording_apps,
        )
    }
}

/// Starts recording. `recording::start` waits for the capture stream (`recv_timeout` caps it at
/// 8 s); on slow devices a sync command would freeze the UI thread, so it runs on the blocking
/// pool. The `recording_starting` CAS already guarantees concurrency safety.
#[tauri::command(rename_all = "camelCase")]
pub async fn start_recording(app: tauri::AppHandle, start_sec: f64) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        recording::start_recording(state, start_sec)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => serde_json::json!({
            "ok": false,
            "error": format!("Failed to join recording-start task: {error}"),
        }),
    }
}

/// Stops recording: joins the capture and writer threads, then the smart channel policy decodes
/// the whole recording to decide. That is hundreds of ms to seconds of blocking work for long
/// recordings, so it must also run on the blocking pool.
#[tauri::command(rename_all = "camelCase")]
pub async fn stop_recording(app: tauri::AppHandle) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        recording::stop_recording(state)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => serde_json::json!({
            "ok": false,
            "error": format!("Failed to join recording-stop task: {error}"),
        }),
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_recording_state(state: State<'_, AppState>) -> crate::recording::RecordingStatePayload {
    common::guarded("get_recording_state", || {
        recording::get_recording_state(state)
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_project_base_scale(state: State<'_, AppState>, base_scale: String) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_project_base_scale",
            serde_json::json!({ "ok": false, "error": "panic in command: set_project_base_scale" }),
            || project::set_project_base_scale(state, base_scale),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_project_custom_scale(
    state: State<'_, AppState>,
    custom_scale: hifishifter_kernel::project::CustomScale,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_project_custom_scale",
            serde_json::json!({ "ok": false, "error": "panic in command: set_project_custom_scale" }),
            || project::set_project_custom_scale(state, custom_scale),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_project_timeline_settings(
    state: State<'_, AppState>,
    beats_per_bar: u32,
    time_signature_denominator: u32,
    grid_size: String,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_project_timeline_settings",
            serde_json::json!({ "ok": false, "error": "panic in command: set_project_timeline_settings" }),
            || {
                project::set_project_timeline_settings(
                    state,
                    beats_per_bar,
                    time_signature_denominator,
                    grid_size,
                )
            },
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn import_project_dialog(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        common::guard_command(
            "import_project_dialog",
            serde_json::json!({ "ok": false, "error": "panic in command: import_project_dialog" }),
            || project_import::import_project_dialog(&app),
        )
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("import_project_dialog task failed: {error}") })
    })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn import_project(
    app: tauri::AppHandle,
    window: Window,
    project_path: String,
    place_at_playhead: Option<bool>,
    import_tempo_map: Option<bool>,
) -> serde_json::Value {
    // Async + blocking pool, like open_project: it parses the whole project file, checks every
    // take's source and fills file metadata (slow on network drives); a sync command would
    // freeze the window and other IPC. A task panic surfaces as a JoinError from spawn_blocking.
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        project_import::import_project(
            state,
            window,
            project_path,
            place_at_playhead,
            import_tempo_map,
        )
    })
    .await
    {
        Ok(result) => result,
        Err(_) => serde_json::json!({ "ok": false, "error": "panic in command: import_project" }),
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_project_stretch_settings(
    state: State<'_, AppState>,
    stretch_algorithm_override: Option<hifishifter_kernel::time_stretch::UserStretchAlgorithm>,
    hifigan_mel_stretch_override: Option<bool>,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_project_stretch_settings",
            serde_json::json!({ "ok": false, "error": "panic in command: set_project_stretch_settings" }),
            || {
                project::set_project_stretch_settings(
                    state,
                    stretch_algorithm_override,
                    hifigan_mel_stretch_override,
                )
            },
        )
    }
}
