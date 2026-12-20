// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/waveform.rs.
//
// Waveform commands do heavy work (mixdown render / audio decode + peak stats). A sync command
// would block the main thread and the whole UI, so all of them are async + spawn_blocking.
use super::*;
use crate::state::AppState;
use tauri::{Manager, State};

#[tauri::command(rename_all = "camelCase")]
pub async fn get_root_mix_waveform_peaks_segment(
    app: tauri::AppHandle,
    track_id: String,
    start_sec: f64,
    duration_sec: f64,
    columns: usize,
) -> waveform::WaveformPeaksSegmentPayload {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        waveform::get_root_mix_waveform_peaks_segment(
            state,
            track_id,
            start_sec,
            duration_sec,
            columns,
        )
    })
    .await
    {
        Ok(result) => result,
        Err(join_error) => {
            // A task panic swallowed into an empty payload must leave a trace, or "why is the
            // whole waveform empty" has no clue (same rule as the sibling commands).
            log::error!("get_root_mix_waveform_peaks_segment join failed: {join_error}");
            waveform::WaveformPeaksSegmentPayload {
                ok: false,
                min: vec![],
                max: vec![],
            }
        }
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn get_track_mix_waveform_peaks_segment(
    app: tauri::AppHandle,
    track_id: String,
    start_sec: f64,
    duration_sec: f64,
    columns: usize,
) -> waveform::WaveformPeaksSegmentPayload {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        waveform::get_track_mix_waveform_peaks_segment(
            state,
            track_id,
            start_sec,
            duration_sec,
            columns,
        )
    })
    .await
    {
        Ok(result) => result,
        Err(join_error) => {
            log::error!("get_track_mix_waveform_peaks_segment join failed: {join_error}");
            waveform::WaveformPeaksSegmentPayload {
                ok: false,
                min: vec![],
                max: vec![],
            }
        }
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn clear_waveform_cache(state: State<'_, AppState>) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "clear_waveform_cache",
            serde_json::json!({ "ok": false, "error": "panic in command: clear_waveform_cache" }),
            || waveform::clear_waveform_cache(state),
        )
    }
}

// ── Waveform v2: binary mipmap ──────────────────────────────────────────

#[tauri::command(rename_all = "camelCase")]
pub async fn get_waveform_mipmap_binary(
    app: tauri::AppHandle,
    source_path: String,
    level: u8,
) -> String {
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        waveform::get_waveform_mipmap_binary(state, source_path, level)
    })
    .await
    .unwrap_or_else(|join_error| {
        log::error!("get_waveform_mipmap_binary join failed: {join_error}");
        String::new()
    })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn preload_waveform_mipmap(
    app: tauri::AppHandle,
    source_path: String,
) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        waveform::preload_waveform_mipmap(state, source_path)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => serde_json::json!({ "ok": false, "error": error.to_string() }),
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn batch_get_waveform_mipmap(
    app: tauri::AppHandle,
    source_paths: Vec<String>,
    levels: Option<Vec<u8>>,
) -> Vec<waveform::BatchWaveformMipmapEntry> {
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        waveform::batch_get_waveform_mipmap(state, source_paths, levels)
    })
    .await
    .unwrap_or_else(|join_error| {
        log::error!("batch_get_waveform_mipmap join failed: {join_error}");
        Vec::new()
    })
}
