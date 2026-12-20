// Command wrappers split out of the `commands.rs` facade; logic stays in commands/core.rs.
use super::*;
use crate::state::AppState;
use hifishifter_kernel::sync::MutexExt;
use tauri::State;

#[tauri::command(rename_all = "camelCase")]
pub fn ping() -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "ping",
            serde_json::json!({ "ok": false, "error": "panic in command: ping" }),
            core::ping,
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_runtime_info(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::RuntimeInfoPayload {
    common::guarded("get_runtime_info", || core::get_runtime_info(state))
}

/// About-dialog data (version / commit / repository link).
#[tauri::command(rename_all = "camelCase")]
pub fn get_about_info() -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "get_about_info",
            serde_json::json!({ "ok": false, "error": "panic in command: get_about_info" }),
            core::get_about_info,
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn consume_startup_project_path(state: State<'_, AppState>) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "consume_startup_project_path",
            serde_json::json!({ "ok": false, "error": "panic in command: consume_startup_project_path" }),
            || core::consume_startup_project_path(state),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn mark_frontend_ready(state: State<'_, AppState>) -> serde_json::Value {
    {
        common::guard_command(
            "mark_frontend_ready",
            serde_json::json!({ "ok": false, "error": "panic in command: mark_frontend_ready" }),
            || core::mark_frontend_ready(state),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_ui_locale(state: State<'_, AppState>, locale: String) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "set_ui_locale",
            serde_json::json!({ "ok": false, "error": "panic in command: set_ui_locale" }),
            || core::set_ui_locale(state, locale),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn get_timeline_state(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "get_timeline_state",
            common::timeline_error_payload("panic in command: get_timeline_state"),
            || core::get_timeline_state(state),
        )
    }
}

/// Lightweight timeline state — skips waveform_preview, pitch_range, and
/// midi_note_data to reduce clone+serialize overhead.
///
/// Not wired up currently: the frontend polls the full `get_timeline_state`. Kept as a ready
/// entry for slimming the polling (the lite payload drops the fields above, so the frontend
/// must merge per field before enabling it).
#[tauri::command(rename_all = "camelCase")]
pub fn get_timeline_state_lite(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "get_timeline_state_lite",
            common::timeline_error_payload("panic in command: get_timeline_state_lite"),
            || core::get_timeline_state_lite(state),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn set_transport(
    state: State<'_, AppState>,
    playhead_sec: Option<f64>,
    bpm: Option<f64>,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "set_transport",
            serde_json::json!({ "ok": false, "error": "panic in command: set_transport" }),
            || {
                // Transport commands are totally ordered (see AppState::transport_lock): seek
                // (including anchor restore in play/stop) must not interleave with play/stop,
                // or timeline.playhead_sec ends up in an intermediate state.
                // Lock via state.inner(): the guard borrows the original 'r lifetime, not the
                // local State wrapper, otherwise passing it by value later hits E0505.
                let _transport_order = state.inner().transport_lock.lock_or_recover();
                core::set_transport(state, playhead_sec, bpm)
            },
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn undo_timeline(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "undo_timeline",
            common::timeline_error_payload("panic in command: undo_timeline"),
            || core::undo_timeline(state),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn redo_timeline(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "redo_timeline",
            common::timeline_error_payload("panic in command: redo_timeline"),
            || core::redo_timeline(state),
        )
    }
}

/// Undo / redo one step: the frontend's only history-stepping entry (same name and
/// parameters as the plugin side). Both hosts (Tauri / plugin) must answer the same command
/// table, otherwise Ctrl+Z fails with `Command history_step not found`.
#[tauri::command(rename_all = "camelCase")]
pub fn history_step(
    state: State<'_, AppState>,
    delta: i64,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        common::guard_command(
            "history_step",
            common::timeline_error_payload("panic in command: history_step"),
            || match delta {
                -1 => state.undo_timeline(),
                1 => state.redo_timeline(),
                _ => common::timeline_error_payload("history step delta must be non-zero"),
            },
        )
    }
}

/// Jump to state number `position` of the history list (same parameters as the plugin's
/// `history_seek`).
#[tauri::command(rename_all = "camelCase")]
pub fn history_seek(
    state: State<'_, AppState>,
    position: usize,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        common::guard_command(
            "history_seek",
            common::timeline_error_payload("panic in command: history_seek"),
            || state.set_history_position(position, crate::state::HistoryJumpIntent::Jump),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn begin_undo_group(
    state: State<'_, AppState>,
    label: Option<String>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "begin_undo_group",
            common::timeline_error_payload("panic in command: begin_undo_group"),
            || state.begin_undo_group(label),
        )
    }
}

/// Per-project switch: whether saving also writes the UNDO history data.
///
/// The global setting (`UiSettings::save_undo_history_by_default`) only sets the initial value
/// for new projects; opening a project always tries to read UNDO data regardless of this switch.
#[tauri::command(rename_all = "camelCase")]
pub fn set_project_save_undo_history(
    state: State<'_, AppState>,
    enabled: bool,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "set_project_save_undo_history",
            serde_json::json!({ "ok": false, "error": "panic in command: set_project_save_undo_history" }),
            || {
                serde_json::json!({
                    "ok": true,
                    "project": state.set_project_save_undo_history(enabled),
                })
            },
        )
    }
}

/// Jump to state number `position` of the history list (double-click on an entry).
///
/// Shares the entry with undo/redo: out of range or no movement returns `ok = false` and the
/// frontend silently skips it.
#[tauri::command(rename_all = "camelCase")]
pub fn set_history_position(
    state: State<'_, AppState>,
    position: usize,
) -> hifishifter_kernel::models::TimelineStatePayload {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "set_history_position",
            common::timeline_error_payload("panic in command: set_history_position"),
            || state.set_history_position(position, crate::state::HistoryJumpIntent::Jump),
        )
    }
}

/// Record the selection change caused by a parameter-editor edge stretch.
///
/// Called by the frontend after the curve write-back succeeds (the new step is appended and
/// the position points at it); the backend stores it on the **current step** and returns it
/// with the payload (`param_selection_restore`) on undo/redo. `ok = false` means the current
/// position is not a parameter-curve step; the frontend ignores it.
#[tauri::command(rename_all = "camelCase")]
pub fn record_param_selection_step(
    state: State<'_, AppState>,
    before: Vec<[f32; 2]>,
    after: Vec<[f32; 2]>,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "record_param_selection_step",
            serde_json::json!({ "ok": false, "error": "panic in command: record_param_selection_step" }),
            || state.record_param_selection_step(before, after),
        )
    }
}

/// History list plus undo/redo availability.
///
/// Synced once on frontend mount, then kept live by the `history_state` event (broadcast on
/// checkpoint / clear / undo / redo / seek); no polling.
#[tauri::command(rename_all = "camelCase")]
pub fn get_history_state(state: State<'_, AppState>) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "get_history_state",
            serde_json::json!({ "ok": false, "error": "panic in command: get_history_state" }),
            || state.history_state_json(),
        )
    }
}

#[tauri::command(rename_all = "camelCase")]
pub fn end_undo_group(state: State<'_, AppState>) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "end_undo_group",
            serde_json::json!({ "ok": false, "error": "panic in command: end_undo_group" }),
            || state.end_undo_group(),
        )
    }
}
