// Command wrappers split out of the `commands.rs` facade; logic stays in commands/params.rs.
use super::*;
use crate::state::AppState;
use tauri::{Manager, State};

#[tauri::command(rename_all = "camelCase")]
pub async fn get_param_frames(
    app: tauri::AppHandle,
    track_id: String,
    param: String,
    start_frame: u32,
    frame_count: u32,
    stride: Option<u32>,
    binary: Option<bool>,
    with_sentinel: Option<bool>,
) -> hifishifter_kernel::models::ParamFramesPayload {
    // Must be async: the frontend requests this at 19-30 Hz during a Slip drag, and each call
    // locks the timeline and fills three arrays per frame; inline on the message-pump thread
    // that shows as "window not responding". The task boundary also turns a panic into
    // `JoinError`, and `guarded` inside the blocking thread keeps it to this one command.
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        common::guarded("get_param_frames", || {
            params::get_param_frames(
                state,
                track_id,
                param,
                start_frame,
                frame_count,
                stride,
                binary,
                with_sentinel,
            )
        })
    })
    .await
    .unwrap_or_else(|error| {
        log::error!("get_param_frames task failed: {error}");
        <hifishifter_kernel::models::ParamFramesPayload as common::PanicFallback>::panic_fallback()
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_param_frames(
    state: State<'_, AppState>,
    track_id: String,
    param: String,
    start_frame: u32,
    values: Vec<f32>,
    checkpoint: Option<bool>,
    present: Option<Vec<bool>>,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "set_param_frames",
            serde_json::json!({ "ok": false, "error": "panic in command: set_param_frames" }),
            || {
                params::set_param_frames(
                    &state,
                    track_id,
                    param,
                    start_frame,
                    values,
                    checkpoint,
                    present,
                )
            },
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn restore_param_frames(
    state: State<'_, AppState>,
    track_id: String,
    param: String,
    start_frame: u32,
    frame_count: u32,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "restore_param_frames",
            serde_json::json!({ "ok": false, "error": "panic in command: restore_param_frames" }),
            || {
                params::restore_param_frames(
                    &state,
                    track_id,
                    param,
                    start_frame,
                    frame_count,
                    checkpoint,
                )
            },
        )
    }
}

/// Convert between volume and dynamics curves (one backend transaction: baseline-compensated
/// conversion, source reset, single undo point).
///
/// Semantics and correctness derivation: `commands/params.rs::convert_mix_param`. The
/// frontend does no conversion: per-frame baselines and curve existence are backend-only.
#[tauri::command(rename_all = "camelCase")]
pub fn convert_mix_param(
    state: State<'_, AppState>,
    track_id: String,
    from: String,
    ranges: Vec<ConvertRange>,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "convert_mix_param",
            serde_json::json!({ "ok": false, "error": "panic in command: convert_mix_param" }),
            || params::convert_mix_param(state, track_id, from, ranges),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_static_param(
    state: State<'_, AppState>,
    track_id: String,
    param: String,
) -> hifishifter_kernel::models::StaticParamValuePayload {
    common::guarded("get_static_param", || {
        params::get_static_param(state, track_id, param)
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_static_param(
    state: State<'_, AppState>,
    track_id: String,
    param: String,
    value: f64,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "set_static_param",
            serde_json::json!({ "ok": false, "error": "panic in command: set_static_param" }),
            || params::set_static_param(&state, track_id, param, value, checkpoint),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn stretch_track_linked_params(
    state: State<'_, AppState>,
    track_id: String,
    mappings: Vec<crate::state::StretchLinkedRangeSec>,
    checkpoint: Option<bool>,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "stretch_track_linked_params",
            serde_json::json!({ "ok": false, "error": "panic in command: stretch_track_linked_params" }),
            || params::stretch_track_linked_params(&state, track_id, mappings, checkpoint),
        )
    }
}
