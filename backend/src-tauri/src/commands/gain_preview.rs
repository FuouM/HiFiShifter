//! Instant audition command for gain dragging.
//!
//! Design notes: docs/backend/src-tauri/commands/gain_preview.md

use hifishifter_kernel::engine_command::GainPreviewTarget;
use tauri::State;

use super::common;
use crate::state::AppState;

#[tauri::command(rename_all = "camelCase")]
pub fn set_gain_preview(
    state: State<'_, AppState>,
    gesture_id: String,
    seq: u64,
    targets: Vec<GainPreviewTarget>,
) -> Result<(), String> {
    // Panic guard: sync commands run inline on the WebView IPC thread and a panic would
    // abort the whole app across the Win32 boundary (docs/thread-model.md rule 1). The
    // `Err(String)` shape turns a panic into an ordinary error string (guard_command also
    // logs it); the fallback is passed eagerly like the json! fallbacks in commands.rs.
    common::guard_command(
        "set_gain_preview",
        Err("panic in command: set_gain_preview".to_string()),
        || {
            state
                .audio_engine
                .set_gain_preview(gesture_id, seq, targets);
            Ok(())
        },
    )
}

#[tauri::command(rename_all = "camelCase")]
pub fn clear_gain_preview(state: State<'_, AppState>, gesture_id: String) -> Result<(), String> {
    common::guard_command(
        "clear_gain_preview",
        Err("panic in command: clear_gain_preview".to_string()),
        || {
            state.audio_engine.clear_gain_preview(gesture_id);
            Ok(())
        },
    )
}
