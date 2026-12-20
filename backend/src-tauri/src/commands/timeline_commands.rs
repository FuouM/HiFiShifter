// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/timeline.rs.
use super::*;
use crate::state::AppState;
use hifishifter_kernel::sync::MutexExt;
use tauri::{Manager, State};

#[tauri::command(rename_all = "camelCase")]
pub async fn import_audio_item(
    app: tauri::AppHandle,
    audio_path: String,
    track_id: Option<Option<String>>,
    start_sec: Option<f64>,
    media_audio_stream_index: Option<usize>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    // Importing large files (video track extraction / full audio decode preview) is slow:
    // offload to the blocking pool so a sync command does not freeze the frontend.
    let scan_handle = app.clone();
    let payload = tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        timeline::import_audio_item(
            state,
            audio_path,
            track_id,
            start_sec,
            media_audio_stream_index,
        )
    })
    .await
    .unwrap_or_else(|error| {
        // A join failure payload goes through timeline_error_payload so fields such as
        // created_clip_ids have one consistent value.
        crate::commands::common::timeline_error_payload(&format!("import task failed: {error}"))
    });
    // The synchronous decision uses a very short decode budget for CONTAINER media (an import
    // must not stall the command thread), so long files stay "undecided". Run a full-budget
    // background scan to settle it, or the fold waits until the project is opened again.
    crate::commands::channel_scan::request_channel_scan(&scan_handle);
    payload
}

#[tauri::command(rename_all = "camelCase")]
pub async fn import_audio_bytes(
    app: tauri::AppHandle,
    file_name: String,
    base64_data: String,
    track_id: Option<Option<String>>,
    start_sec: Option<f64>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    // base64 decode + write to disk + import parsing may be slow: also on the blocking pool.
    let scan_handle = app.clone();
    let payload = tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        timeline::import_audio_bytes(state, file_name, base64_data, track_id, start_sec)
    })
    .await
    .unwrap_or_else(|error| {
        // A join failure payload goes through timeline_error_payload so fields such as
        // created_clip_ids have one consistent value.
        crate::commands::common::timeline_error_payload(&format!("import task failed: {error}"))
    });
    // As in `import_audio_item`: hand the short-budget verdict to the full-budget background scan.
    crate::commands::channel_scan::request_channel_scan(&scan_handle);
    payload
}

#[tauri::command(rename_all = "camelCase")]
pub fn add_track(
    state: State<'_, AppState>,
    name: Option<String>,
    parent_track_id: Option<String>,
    index: Option<usize>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "add_track",
            common::timeline_error_payload("panic in command: add_track"),
            || timeline::add_track(state, name, parent_track_id, index),
        )
    }
}

/// Creates a whole track subtree in one call (directory import: "one track group per folder").
/// Returns a `Value` rather than `TimelineStatePayload` because the new track ids must be
/// returned too, and the `add_track` family never returns ids (diffing id sets is O(N^2)).
#[tauri::command(rename_all = "camelCase")]
pub async fn add_track_tree(
    app: tauri::AppHandle,
    nodes: Vec<crate::state::TrackTreeNode>,
    insert_index: Option<usize>,
) -> serde_json::Value {
    /*
     * async + spawn_blocking: this locks the timeline, clones it whole for the audio engine and
     * builds a FULL payload (every clip's complete MIDI note array); with dozens of tracks per
     * directory import that would all run on the IPC thread that also pumps window messages. The
     * task boundary also turns a panic into a JoinError.
     */
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        let mut tl = state.timeline.lock_or_recover();
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::AddTrack);
        let created_track_ids = tl.add_track_tree(&nodes, insert_index);
        state.audio_engine.update_timeline(tl.clone());
        let mut payload = state.timeline_payload(&tl);
        payload.project = Some(state.project_meta_payload());
        serde_json::json!({
            "timeline": payload,
            "createdTrackIds": created_track_ids,
        })
    })
    .await
    .unwrap_or_else(|error| {
        serde_json::json!({ "ok": false, "error": format!("add_track_tree task failed: {error}") })
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn remove_track(
    state: State<'_, AppState>,
    track_id: String,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "remove_track",
            common::timeline_error_payload("panic in command: remove_track"),
            || timeline::remove_track(state, track_id),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn duplicate_track(
    state: State<'_, AppState>,
    track_id: String,
    parent_track_id: Option<String>,
    target_index: Option<usize>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "duplicate_track",
            common::timeline_error_payload("panic in command: duplicate_track"),
            || timeline::duplicate_track(state, track_id, parent_track_id, target_index),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn move_track(
    state: State<'_, AppState>,
    track_id: String,
    target_index: usize,
    parent_track_id: Option<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "move_track",
            common::timeline_error_payload("panic in command: move_track"),
            || timeline::move_track(state, track_id, target_index, parent_track_id),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_track_state(
    state: State<'_, AppState>,
    track_id: String,
    muted: Option<bool>,
    solo: Option<bool>,
    volume: Option<f32>,
    compose_enabled: Option<bool>,
    pitch_analysis_algo: Option<String>,
    color: Option<String>,
    name: Option<String>,
    preview_gesture_id: Option<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_track_state",
            common::timeline_error_payload("panic in command: set_track_state"),
            || {
                timeline::set_track_state(
                    state,
                    track_id,
                    muted,
                    solo,
                    volume,
                    compose_enabled,
                    pitch_analysis_algo,
                    color,
                    name,
                    preview_gesture_id,
                )
            },
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn select_track(
    state: State<'_, AppState>,
    track_id: String,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "select_track",
            common::timeline_error_payload("panic in command: select_track"),
            || timeline::select_track(state, track_id),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_project_length(
    state: State<'_, AppState>,
    project_sec: f64,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_project_length",
            common::timeline_error_payload("panic in command: set_project_length"),
            || timeline::set_project_length(state, project_sec),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_track_summary(
    state: State<'_, AppState>,
    track_id: Option<String>,
) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "get_track_summary",
            serde_json::json!({ "ok": false, "error": "panic in command: get_track_summary" }),
            || timeline::get_track_summary(state, track_id),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn add_clip(
    app: tauri::AppHandle,
    track_id: Option<String>,
    name: Option<String>,
    start_sec: Option<f64>,
    length_sec: Option<f64>,
    source_path: Option<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    // In smart mode audio is decoded BEFORE the timeline lock to decide channels; even with the
    // short budget that can cost hundreds of ms on slow or network drives, and a sync command on
    // the main thread would freeze the whole frontend, so offload to the blocking pool (same
    // pattern as import_audio_item).
    let scan_handle = app.clone();
    let payload = tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        timeline::add_clip(state, track_id, name, start_sec, length_sec, source_path)
    })
    .await
    .unwrap_or_else(|error| {
        // A join failure payload goes through timeline_error_payload so fields such as
        // created_clip_ids have one consistent value.
        crate::commands::common::timeline_error_payload(&format!("add clip task failed: {error}"))
    });
    // The short container budget leaves long media "pending": settle it with a full-budget
    // background scan.
    crate::commands::channel_scan::request_channel_scan(&scan_handle);
    payload
}

#[tauri::command(rename_all = "camelCase")]
pub async fn create_clips_bulk(
    app: tauri::AppHandle,
    payload: crate::state::CreateClipsBulkPayload,
) -> hifishifter_kernel::models::TimelineStatePayload {
    // Same: the template's channel decision decodes audio (grouped by source path, so the decode
    // volume scales with the file count); it is still disk IO outside the lock and must not occupy
    // the main thread.
    let scan_handle = app.clone();
    let payload = tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        timeline::create_clips_bulk(state, payload)
    })
    .await
    .unwrap_or_else(|error| {
        // A join failure payload goes through timeline_error_payload so fields such as
        // created_clip_ids have one consistent value.
        crate::commands::common::timeline_error_payload(&format!(
            "create clips task failed: {error}"
        ))
    });
    crate::commands::channel_scan::request_channel_scan(&scan_handle);
    payload
}

#[tauri::command(rename_all = "camelCase")]
pub fn remove_clip(
    state: State<'_, AppState>,
    clip_id: String,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "remove_clip",
            common::timeline_error_payload("panic in command: remove_clip"),
            || timeline::remove_clip(state, clip_id),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn remove_clips(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "remove_clips",
            common::timeline_error_payload("panic in command: remove_clips"),
            || timeline::remove_clips(state, clip_ids),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn move_clip(
    state: State<'_, AppState>,
    clip_id: String,
    start_sec: f64,
    track_id: Option<String>,
    move_linked_params: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "move_clip",
            common::timeline_error_payload("panic in command: move_clip"),
            || timeline::move_clip(state, clip_id, start_sec, track_id, move_linked_params),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn move_clips(
    state: State<'_, AppState>,
    moves: Vec<crate::state::MoveClipPayload>,
    move_linked_params: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "move_clips",
            common::timeline_error_payload("panic in command: move_clips"),
            || timeline::move_clips(state, moves, move_linked_params),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_clip_linked_params(state: State<'_, AppState>, clip_id: String) -> serde_json::Value {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "get_clip_linked_params",
            serde_json::json!({ "ok": false, "error": "panic in command: get_clip_linked_params" }),
            || timeline::get_clip_linked_params(state, clip_id),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn apply_clip_linked_params(
    state: State<'_, AppState>,
    clip_id: String,
    linked_params: crate::state::LinkedParamCurvesPayload,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "apply_clip_linked_params",
            common::timeline_error_payload("panic in command: apply_clip_linked_params"),
            || timeline::apply_clip_linked_params(state, clip_id, linked_params),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_clip_state(
    state: State<'_, AppState>,
    clip_id: String,
    name: Option<String>,
    start_sec: Option<f64>,
    length_sec: Option<f64>,
    // The name must carry the layer: Take-level gain (take property panel; REAPER take `D_VOL`).
    // A bare `gain` also named the item-level gain, mismatching the write and display layers.
    take_gain: Option<f32>,
    muted: Option<bool>,
    source_start_sec: Option<f64>,
    source_end_sec: Option<f64>,
    playback_rate: Option<f32>,
    clip_playback_rate: Option<f32>,
    reversed: Option<bool>,
    loop_enabled: Option<bool>,
    snap_offset_sec: Option<f64>,
    fade_in_sec: Option<f64>,
    fade_out_sec: Option<f64>,
    fade_in_shape: Option<f64>,
    fade_out_shape: Option<f64>,
    fade_in_dir: Option<f64>,
    fade_out_dir: Option<f64>,
    auto_fade_in_sec: Option<f64>,
    auto_fade_out_sec: Option<f64>,
    color: Option<String>,
    formant_morph: Option<crate::state::ClipFormantMorph>,
    checkpoint: Option<bool>,
    fade_in_s: Option<f64>,
    fade_out_s: Option<f64>,
    // Keep appended LAST: Tauri maps frontend positional arguments by position, so inserting in
    // the middle shifts every later parameter by one.
    item_gain: Option<f32>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    // Panic guard: this is the hot path of every clip edit and the logic is complex; a sync
    // command runs inline on the WebView IPC thread where a panic aborts the app. Turn it into a
    // timeline failure payload (errors go via missing_files, see common::timeline_error_payload).
    common::guard_command(
        "set_clip_state",
        common::timeline_error_payload("panic in command: set_clip_state"),
        move || {
            timeline::set_clip_state(
                state,
                clip_id,
                name,
                start_sec,
                length_sec,
                take_gain,
                muted,
                source_start_sec,
                source_end_sec,
                playback_rate,
                clip_playback_rate,
                reversed,
                loop_enabled,
                snap_offset_sec,
                fade_in_sec,
                fade_out_sec,
                fade_in_shape,
                fade_out_shape,
                fade_in_dir,
                fade_out_dir,
                auto_fade_in_sec,
                auto_fade_out_sec,
                color,
                formant_morph,
                checkpoint,
                fade_in_s,
                fade_out_s,
                item_gain,
            )
        },
    )
}

#[tauri::command(rename_all = "camelCase")]
pub async fn set_clips_state_bulk(
    app: tauri::AppHandle,
    updates: Vec<crate::state::BulkClipStatePatch>,
    checkpoint: Option<bool>,
    preview_gesture_id: Option<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    /*
     * async + spawn_blocking: this is the Slip commit path (lock the timeline, apply N patches,
     * clone it whole for the engine, build the scoped payload). Running it inline on the IPC
     * thread, which is also the window message pump, silenced the log in a crash. On the blocking
     * pool the main thread only marshals; the task boundary also turns a panic into a JoinError.
     *
     * Ordering is unchanged: the frontend awaits one by one, writes are still serialized by the
     * timeline mutex, and out-of-order replies are arbitrated by the payload `revision` (see
     * `applyTimelineState`).
     */
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        timeline::set_clips_state_bulk(&state, updates, checkpoint, preview_gesture_id)
    })
    .await
    .unwrap_or_else(|error| {
        common::timeline_error_payload(&format!("set_clips_state_bulk task failed: {error}"))
    })
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_clip_active_take(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    checkpoint: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_clip_active_take",
            common::timeline_error_payload("panic in command: set_clip_active_take"),
            || timeline::set_clip_active_take(state, clip_id, take_id, checkpoint),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn cycle_clip_takes(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
    direction: Option<i32>,
    checkpoint: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "cycle_clip_takes",
            common::timeline_error_payload("panic in command: cycle_clip_takes"),
            || timeline::cycle_clip_takes(state, clip_ids, direction.unwrap_or(1), checkpoint),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn pack_clips_into_takes(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
    checkpoint: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "pack_clips_into_takes",
            common::timeline_error_payload("panic in command: pack_clips_into_takes"),
            || timeline::pack_clips_into_takes(state, clip_ids, checkpoint),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn explode_clip_takes(
    state: State<'_, AppState>,
    clip_id: String,
    checkpoint: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "explode_clip_takes",
            common::timeline_error_payload("panic in command: explode_clip_takes"),
            || timeline::explode_clip_takes(state, clip_id, checkpoint),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn duplicate_clip_take(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    checkpoint: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "duplicate_clip_take",
            common::timeline_error_payload("panic in command: duplicate_clip_take"),
            || timeline::duplicate_clip_take(state, clip_id, take_id, checkpoint),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn remove_clip_take(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    checkpoint: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "remove_clip_take",
            common::timeline_error_payload("panic in command: remove_clip_take"),
            || timeline::remove_clip_take(state, clip_id, take_id, checkpoint),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn rename_clip_take(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    name: String,
    checkpoint: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "rename_clip_take",
            common::timeline_error_payload("panic in command: rename_clip_take"),
            || timeline::rename_clip_take(state, clip_id, take_id, name, checkpoint),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_clip_take_reversed(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    reversed: bool,
    checkpoint: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_clip_take_reversed",
            common::timeline_error_payload("panic in command: set_clip_take_reversed"),
            || timeline::set_clip_take_reversed(state, clip_id, take_id, reversed, checkpoint),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_clip_take_channel_mode(
    state: State<'_, AppState>,
    clip_id: String,
    take_id: String,
    channel_mode: i32,
    checkpoint: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "set_clip_take_channel_mode",
            common::timeline_error_payload("panic in command: set_clip_take_channel_mode"),
            || {
                timeline::set_clip_take_channel_mode(
                    state,
                    clip_id,
                    take_id,
                    channel_mode,
                    checkpoint,
                )
            },
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn scan_and_convert_fake_stereo(
    app: tauri::AppHandle,
    clip_ids: Option<Vec<String>>,
    dry_run: Option<bool>,
) -> hifishifter_kernel::models::FakeStereoScanPayload {
    // A whole-project scan decodes audio per take (dozens of takes x several MB); on the main
    // thread it would freeze the frontend. Offload to the blocking pool like import_audio_item.
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        timeline::scan_and_convert_fake_stereo(state, clip_ids, dry_run)
    })
    .await
    .unwrap_or_else(|error| hifishifter_kernel::models::FakeStereoScanPayload {
        ok: false,
        scanned: 0,
        converted: 0,
        pending: 0,
        entries: Vec::new(),
        pending_files: Some(vec![format!("scan task failed: {error}")]),
        eligibility: hifishifter_kernel::models::FakeStereoScanEligibility::default(),
    })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn add_clip_take_from_media(
    app: tauri::AppHandle,
    clip_id: String,
    source_path: String,
    name: Option<String>,
    checkpoint: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    // Same: swapping the source / adding a take decides channels outside the lock (may decode
    // audio): offload to the blocking pool.
    let scan_handle = app.clone();
    let payload = tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        timeline::add_clip_take_from_media(state, clip_id, source_path, name, checkpoint)
    })
    .await
    .unwrap_or_else(|error| {
        // A join failure payload goes through timeline_error_payload so fields such as
        // created_clip_ids have one consistent value.
        crate::commands::common::timeline_error_payload(&format!("add take task failed: {error}"))
    });
    crate::commands::channel_scan::request_channel_scan(&scan_handle);
    payload
}

#[tauri::command(rename_all = "camelCase")]
pub async fn import_media_files_as_takes(
    app: tauri::AppHandle,
    paths: Vec<String>,
    track_id: Option<String>,
    start_sec: Option<f64>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    // Multi-file import probes each header and decides the channel policy (smart mode may decode
    // audio): offload to the blocking pool like the import_audio_item family.
    let scan_handle = app.clone();
    let payload = tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        timeline::import_media_files_as_takes(state, paths, track_id, start_sec)
    })
    .await
    .unwrap_or_else(|error| {
        // A join failure payload goes through timeline_error_payload so fields such as
        // created_clip_ids have one consistent value.
        crate::commands::common::timeline_error_payload(&format!(
            "import media files task failed: {error}"
        ))
    });
    // As in `import_audio_item`: the sync decision for container media uses a short decode
    // budget, so long files stay "undecided"; settle them with a full-budget background scan.
    crate::commands::channel_scan::request_channel_scan(&scan_handle);
    payload
}

#[tauri::command(rename_all = "camelCase")]
pub fn duplicate_clips_bulk(
    state: State<'_, AppState>,
    payload: crate::state::DuplicateClipsBulkPayload,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "duplicate_clips_bulk",
            common::timeline_error_payload("panic in command: duplicate_clips_bulk"),
            || timeline::duplicate_clips_bulk(state, payload),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn replace_clip_source(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
    new_source_path: String,
    replace_same_source: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "replace_clip_source",
            common::timeline_error_payload("panic in command: replace_clip_source"),
            || timeline::replace_clip_source(state, clip_ids, new_source_path, replace_same_source),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn check_source_files_changed(
    app: tauri::AppHandle,
) -> hifishifter_kernel::models::CheckSourceFilesChangedPayload {
    // Async + blocking pool: the frontend calls this on every window refocus. It is two-phase
    // (clone the list under the lock, IO outside), but a sync command would run exists/metadata/
    // fingerprint reads on the IPC thread, and one exists() on a disconnected or cold network
    // drive can stall for seconds. A panic becomes an empty result via JoinError.
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        common::guarded("check_source_files_changed", || {
            timeline::check_source_files_changed(state)
        })
    })
    .await
    {
        Ok(result) => result,
        Err(_) => {
            <hifishifter_kernel::models::CheckSourceFilesChangedPayload as common::PanicFallback>::panic_fallback(
            )
        }
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn search_source_file_replacements(
    state: State<'_, AppState>,
    folder_path: String,
    clip_ids: Vec<String>,
    search_mode: hifishifter_kernel::models::SearchSourceFileMode,
) -> Result<hifishifter_kernel::models::SearchSourceFileMatchesPayload, String> {
    timeline::search_source_file_replacements(state, folder_path, clip_ids, search_mode).await
}

#[tauri::command(rename_all = "camelCase")]
pub fn split_clip(
    state: State<'_, AppState>,
    clip_id: String,
    split_sec: f64,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "split_clip",
            common::timeline_error_payload("panic in command: split_clip"),
            || timeline::split_clip(state, clip_id, split_sec),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn split_clips_at(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
    split_sec: f64,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "split_clips_at",
            common::timeline_error_payload("panic in command: split_clips_at"),
            || timeline::split_clips_at(state, clip_ids, split_sec),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub async fn analyze_clip_silence(
    app: tauri::AppHandle,
    clip_ids: Vec<String>,
    options: hifishifter_kernel::models::SilenceDetectOptionsPayload,
) -> hifishifter_kernel::models::SilenceAnalyzeResultPayload {
    // Full-file decode per Take + per-hop analysis is heavy, and the settings dialog's live
    // preview calls it on every option change: use spawn_blocking (like analyze_clip_formants).
    // A JoinError (task panic) is treated as a dry run with no report.
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        silence::analyze_clip_silence(state, clip_ids, options)
    })
    .await
    .unwrap_or(hifishifter_kernel::models::SilenceAnalyzeResultPayload {
        ok: false,
        reports: Vec::new(),
    })
}

#[tauri::command(rename_all = "camelCase")]
pub async fn remove_clip_silence(
    app: tauri::AppHandle,
    clip_ids: Vec<String>,
    options: hifishifter_kernel::models::SilenceDetectOptionsPayload,
) -> Result<hifishifter_kernel::models::RemoveSilenceResultPayload, String> {
    // Same: analysis and geometry transforms before the cut are heavy: blocking pool. On Err
    // (including a task panic) the frontend keeps the dialog open and shows the failure.
    tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        silence::remove_clip_silence(state, clip_ids, options)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "camelCase")]
pub fn close_track_gaps(
    state: State<'_, AppState>,
    track_id: String,
    from_sec: f64,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "close_track_gaps",
            common::timeline_error_payload("panic in command: close_track_gaps"),
            || timeline::close_track_gaps(state, track_id, from_sec),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn glue_clips(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "glue_clips",
            common::timeline_error_payload("panic in command: glue_clips"),
            || timeline::glue_clips(state, clip_ids),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn group_clips(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "group_clips",
            common::timeline_error_payload("panic in command: group_clips"),
            || {
                let mut tl = state.timeline.lock_or_recover();
                // Decide BEFORE checkpointing: with fewer than two clips (or all already in one
                // group) `group_clips` changes nothing, yet the checkpoint would already have
                // pushed an undo step. The test mirrors the kernel's write condition: at least two
                // live clips not yet in the same group.
                let groupable = {
                    let live: Vec<&crate::state::Clip> = clip_ids
                        .iter()
                        .filter_map(|id| tl.clips.iter().find(|c| c.id == *id))
                        .collect();
                    let distinct_groups: std::collections::HashSet<Option<String>> =
                        live.iter().map(|c| c.group_id.clone()).collect();
                    live.len() >= 2 && distinct_groups.len() > 1
                };
                if !groupable {
                    let payload = state.timeline_payload(&tl);
                    drop(tl);
                    return payload;
                }
                state.checkpoint_timeline(&tl, crate::state::HistoryOp::GroupClips);
                tl.group_clips(&clip_ids);
                let payload = state.timeline_payload(&tl);
                drop(tl);
                payload
            },
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn ungroup_clips(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "ungroup_clips",
            common::timeline_error_payload("panic in command: ungroup_clips"),
            || {
                let mut tl = state.timeline.lock_or_recover();
                // Decide BEFORE checkpointing: `ungroup_clips` is a no-op when no selected clip is
                // in a group.
                let any_grouped = clip_ids.iter().any(|id| {
                    tl.clips
                        .iter()
                        .find(|c| c.id == *id)
                        .is_some_and(|c| c.group_id.is_some())
                });
                if !any_grouped {
                    let payload = state.timeline_payload(&tl);
                    drop(tl);
                    return payload;
                }
                state.checkpoint_timeline(&tl, crate::state::HistoryOp::UngroupClips);
                tl.ungroup_clips(&clip_ids);
                let payload = state.timeline_payload(&tl);
                drop(tl);
                payload
            },
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn toggle_group_disabled(
    state: State<'_, AppState>,
    group_id: String,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "toggle_group_disabled",
            common::timeline_error_payload("panic in command: toggle_group_disabled"),
            || {
                let mut tl = state.timeline.lock_or_recover();
                state.checkpoint_timeline(&tl, crate::state::HistoryOp::ToggleGroupDisabled);
                tl.toggle_group_disabled(&group_id);
                let payload = state.timeline_payload(&tl);
                drop(tl);
                payload
            },
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn convert_clips_to_pitch_reference(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "convert_clips_to_pitch_reference",
            common::timeline_error_payload("panic in command: convert_clips_to_pitch_reference"),
            || timeline::convert_clips_to_pitch_reference(state, clip_ids),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn update_pitch_reference(
    state: State<'_, AppState>,
    clip_ids: Vec<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "update_pitch_reference",
            common::timeline_error_payload("panic in command: update_pitch_reference"),
            || timeline::update_pitch_reference(state, clip_ids),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn select_clip(
    state: State<'_, AppState>,
    clip_id: Option<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: sync commands run inline on the WebView IPC thread; a panic crossing
        // the Win32 message-loop FFI boundary aborts the app. Turn it into a failure value.
        common::guard_command(
            "select_clip",
            common::timeline_error_payload("panic in command: select_clip"),
            || timeline::select_clip(state, clip_id),
        )
    }
}
