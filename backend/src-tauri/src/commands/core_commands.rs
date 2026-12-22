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

command! {
    pub fn get_runtime_info(
        state: State<'_, AppState>,
    ) -> hifishifter_kernel::models::RuntimeInfoPayload {
        core::get_runtime_info(state)
    }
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

command! {
    pub fn consume_startup_project_path(state: State<'_, AppState>) -> serde_json::Value {
        core::consume_startup_project_path(state)
    }
}

command! {
    pub fn mark_frontend_ready(state: State<'_, AppState>) -> serde_json::Value {
        core::mark_frontend_ready(state)
    }
}

command! {
    pub fn set_ui_locale(state: State<'_, AppState>, locale: String) -> serde_json::Value {
        core::set_ui_locale(state, locale)
    }
}

command! {
    pub fn get_timeline_state(
        state: State<'_, AppState>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        core::get_timeline_state(state)
    }
}

command! {
    /// Lightweight timeline state — skips waveform_preview, pitch_range, and
    /// midi_note_data to reduce clone+serialize overhead.
    ///
    /// Not wired up currently: the frontend polls the full `get_timeline_state`. Kept as a ready
    /// entry for slimming the polling (the lite payload drops the fields above, so the frontend
    /// must merge per field before enabling it).
    pub fn get_timeline_state_lite(
        state: State<'_, AppState>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        core::get_timeline_state_lite(state)
    }
}

command! {
    pub fn set_transport(
        state: State<'_, AppState>,
        playhead_sec: Option<f64>,
        bpm: Option<f64>,
    ) -> serde_json::Value {
        // Transport commands are totally ordered (see AppState::transport_lock): seek
        // (including anchor restore in play/stop) must not interleave with play/stop,
        // or timeline.playhead_sec ends up in an intermediate state.
        // Lock via state.inner(): the guard borrows the original 'r lifetime, not the
        // local State wrapper, otherwise passing it by value later hits E0505.
        let _transport_order = state.inner().transport_lock.lock_or_recover();
        core::set_transport(state, playhead_sec, bpm)
    }
}

command! {
    pub fn undo_timeline(
        state: State<'_, AppState>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        core::undo_timeline(state)
    }
}

command! {
    pub fn redo_timeline(
        state: State<'_, AppState>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        core::redo_timeline(state)
    }
}

command! {
    /// Undo / redo one step: the frontend's only history-stepping entry (same name and
    /// parameters as the plugin side). Both hosts (Tauri / plugin) must answer the same command
    /// table, otherwise Ctrl+Z fails with `Command history_step not found`.
    pub fn history_step(
        state: State<'_, AppState>,
        delta: i64,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        match delta {
            -1 => state.undo_timeline(),
            1 => state.redo_timeline(),
            _ => common::timeline_error_payload("history step delta must be non-zero"),
        }
    }
}

command! {
    /// Jump to state number `position` of the history list (same parameters as the plugin's
    /// `history_seek`).
    pub fn history_seek(
        state: State<'_, AppState>,
        position: usize,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        state.set_history_position(position, crate::state::HistoryJumpIntent::Jump)
    }
}

command! {
    pub fn begin_undo_group(
        state: State<'_, AppState>,
        label: Option<String>,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        state.begin_undo_group(label)
    }
}

command! {
    /// Per-project switch: whether saving also writes the UNDO history data.
    ///
    /// The global setting (`UiSettings::save_undo_history_by_default`) only sets the initial value
    /// for new projects; opening a project always tries to read UNDO data regardless of this switch.
    pub fn set_project_save_undo_history(
        state: State<'_, AppState>,
        enabled: bool,
    ) -> serde_json::Value {
        serde_json::json!({
            "ok": true,
            "project": state.set_project_save_undo_history(enabled),
        })
    }
}

command! {
    /// Jump to state number `position` of the history list (double-click on an entry).
    ///
    /// Shares the entry with undo/redo: out of range or no movement returns `ok = false` and the
    /// frontend silently skips it.
    pub fn set_history_position(
        state: State<'_, AppState>,
        position: usize,
    ) -> hifishifter_kernel::models::TimelineStatePayload {
        state.set_history_position(position, crate::state::HistoryJumpIntent::Jump)
    }
}

command! {
    /// Record the selection change caused by a parameter-editor edge stretch.
    ///
    /// Called by the frontend after the curve write-back succeeds (the new step is appended and
    /// the position points at it); the backend stores it on the **current step** and returns it
    /// with the payload (`param_selection_restore`) on undo/redo. `ok = false` means the current
    /// position is not a parameter-curve step; the frontend ignores it.
    pub fn record_param_selection_step(
        state: State<'_, AppState>,
        before: Vec<[f32; 2]>,
        after: Vec<[f32; 2]>,
    ) -> serde_json::Value {
        state.record_param_selection_step(before, after)
    }
}

command! {
    /// History list plus undo/redo availability.
    ///
    /// Synced once on frontend mount, then kept live by the `history_state` event (broadcast on
    /// checkpoint / clear / undo / redo / seek); no polling.
    pub fn get_history_state(state: State<'_, AppState>) -> serde_json::Value {
        state.history_state_json()
    }
}

command! {
    pub fn end_undo_group(state: State<'_, AppState>) -> serde_json::Value {
        state.end_undo_group()
    }
}
