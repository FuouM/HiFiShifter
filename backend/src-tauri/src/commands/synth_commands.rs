// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/synth.rs.
use super::*;
use crate::state::AppState;
use tauri::{Manager, State};

#[tauri::command(rename_all = "camelCase")]
pub fn load_default_model(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::ModelConfigPayload {
    common::guarded("load_default_model", || synth::load_default_model(state))
}

#[tauri::command(rename_all = "camelCase")]
pub fn load_model(
    state: State<'_, AppState>,
    model_dir: String,
) -> hifishifter_kernel::models::ModelConfigPayload {
    common::guarded("load_model", || synth::load_model(state, model_dir))
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_pitch_shift(semitones: f64) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_pitch_shift",
            serde_json::json!({ "ok": false, "error": "panic in command: set_pitch_shift" }),
            || synth::set_pitch_shift(semitones),
        )
    }
}

// Neural synthesis can take minutes: like synthesize, run it on the blocking pool so a sync
// command does not freeze the UI; the spawn_blocking boundary also turns a panic into a
// JoinError (it cannot cross the WebView IPC FFI boundary and abort the app).
#[tauri::command(rename_all = "camelCase")]
pub async fn process_audio(
    app: tauri::AppHandle,
    audio_path: String,
) -> hifishifter_kernel::models::ProcessAudioPayload {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        synth::process_audio(state, audio_path)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => {
            log::error!("process_audio: join task failed: {error}");
            hifishifter_kernel::models::ProcessAudioPayload {
                ok: false,
                audio: None,
                feature: None,
                timeline: None,
            }
        }
    }
}

// A full mixdown render can take minutes and must run on the blocking pool; a sync command
// would run on the main thread and freeze the UI (same as export_audio_advanced).
#[tauri::command(rename_all = "camelCase")]
pub async fn synthesize(app: tauri::AppHandle) -> hifishifter_kernel::models::SynthesizePayload {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        synth::synthesize(state)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => {
            log::error!("synthesize: join task failed: {error}");
            hifishifter_kernel::models::SynthesizePayload {
                ok: false,
                sample_rate: 44100,
                num_samples: 0,
                duration_sec: 0.0,
            }
        }
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn save_synthesized(app: tauri::AppHandle, output_path: String) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        synth::save_synthesized(state, output_path)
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

#[tauri::command(rename_all = "camelCase")]
pub async fn save_separated(app: tauri::AppHandle, output_dir: String) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        synth::save_separated(state, output_dir)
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

#[tauri::command(rename_all = "camelCase")]
pub async fn export_audio_advanced(
    app: tauri::AppHandle,
    request: synth::ExportAudioRequest,
) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        synth::export_audio_advanced(state, request)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => serde_json::json!({
            "ok": false,
            "mode": "unknown",
            "error": format!("Failed to join export task: {error}"),
        }),
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn cancel_export_audio() -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "cancel_export_audio",
            serde_json::json!({ "ok": false, "error": "panic in command: cancel_export_audio" }),
            synth::cancel_export_audio,
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_export_audio_defaults(state: State<'_, AppState>) -> synth::ExportAudioDefaultsPayload {
    common::guarded("get_export_audio_defaults", || {
        synth::get_export_audio_defaults(state)
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn preview_export_audio_plan(
    state: State<'_, AppState>,
    request: synth::ExportAudioRequest,
) -> synth::ExportAudioPlanPayload {
    common::guarded("preview_export_audio_plan", || {
        synth::preview_export_audio_plan(state, request)
    })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn quick_export_selected_clips(
    app: tauri::AppHandle,
    request: synth::QuickExportSelectedClipsRequest,
) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        synth::quick_export_selected_clips(state, request)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => serde_json::json!({
            "ok": false,
            "error": format!("Failed to join quick export task: {error}"),
        }),
    }
}
