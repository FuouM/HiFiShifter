// Command wrappers split out of the `commands.rs` facade; logic stays in commands/midi_export.rs.
use super::*;
use crate::state::AppState;
use hifishifter_kernel::pitch_midi_export;
use hifishifter_kernel::sync::MutexExt;
use tauri::{Manager, State};

#[tauri::command(rename_all = "camelCase")]
pub async fn export_pitch_to_midi(
    app: tauri::AppHandle,
    request: midi_export::MidiExportRequest,
) -> serde_json::Value {
    // Pitch export may trigger FCPE analysis (minutes for long material): run on the blocking
    // pool, or a sync command would hold the main thread and freeze the UI and other IPC.
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        // Snapshot the timeline: clone under a short lock and **release immediately** (FCPE
        // analysis can take minutes and would freeze all commands and UI polling under the lock).
        // Poison recovery follows the repo-wide policy (see hifishifter-plugin-core/src/sync.rs).
        let timeline = state.timeline.lock_or_recover().clone();
        midi_export::export_pitch_to_midi(&timeline, request)
    })
    .await
    {
        Ok(payload) => payload,
        Err(e) => serde_json::json!({
            "ok": false,
            "error": format!("export_pitch_to_midi join failed: {e}"),
        }),
    }
}

/// The export's coverage and GAME window count; reads no audio and runs no FCPE or GAME.
#[tauri::command(rename_all = "camelCase")]
pub async fn preview_pitch_midi_export(
    app: tauri::AppHandle,
    request: pitch_midi_export::PitchMidiExportPreviewRequest,
) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state: State<'_, AppState> = app.state();
        let timeline = state.timeline.lock_or_recover().clone();
        let preview = pitch_midi_export::preview_pitch_midi_export(&timeline, &request.tracks);
        serde_json::to_value(preview).unwrap_or_else(|error| {
            serde_json::json!({"ok": false, "error": format!("preview serialization failed: {error}")})
        })
    })
    .await
    {
        Ok(payload) => payload,
        Err(error) => serde_json::json!({
            "ok": false,
            "error": format!("preview_pitch_midi_export join failed: {error}"),
        }),
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_pitch_midi_export_progress() -> pitch_midi_export::PitchMidiExportProgress {
    common::guard_command(
        "get_pitch_midi_export_progress",
        pitch_midi_export::PitchMidiExportProgress::default(),
        pitch_midi_export::get_pitch_midi_export_progress,
    )
}

/// Cancels the running pitch export; does nothing when none runs.
#[tauri::command(rename_all = "camelCase")]
pub fn cancel_pitch_midi_export() -> serde_json::Value {
    common::guard_json_command("cancel_pitch_midi_export", || {
        pitch_midi_export::cancel_pitch_midi_export();
        serde_json::json!({"ok": true})
    })
}
