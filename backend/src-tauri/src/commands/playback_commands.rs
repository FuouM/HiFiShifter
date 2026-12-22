// Command wrappers split out of the `commands.rs` facade; logic stays in commands/playback.rs.
use super::*;
use crate::state::AppState;
use hifishifter_kernel::sync::MutexExt;
use tauri::State;

command! {
    pub fn set_metronome(
        state: State<'_, AppState>,
        enabled: bool,
        gain: f64,
        mode: String,
        accent: bool,
        sound: String,
    ) -> serde_json::Value {
        playback::set_metronome(state, enabled, gain, mode, accent, sound)
    }
}

command! {
    pub fn play_original(state: State<'_, AppState>) -> serde_json::Value {
        // Transport commands are totally ordered (see AppState::transport_lock): under
        // rapid play/pause/stop, concurrent runs on the Tauri pool would interleave stop
        // and play (stop kills a just-started playback / play reads a half-written
        // playhead). The heaviest work under the lock is the metronome table rebuild (ms).
        let _transport_order = state.inner().transport_lock.lock_or_recover();
        playback::play_original(state)
    }
}

command! {
    pub fn stop_audio(state: State<'_, AppState>) -> serde_json::Value {
        let _transport_order = state.inner().transport_lock.lock_or_recover();
        playback::stop_audio(state)
    }
}

command! {
    pub fn get_playback_state(
        state: State<'_, AppState>,
    ) -> hifishifter_kernel::models::PlaybackStatePayload {
        // Same lock as play/stop: polling sees (is_playing, base, position) from a completed
        // transport command, never a stop+play intermediate state.
        let _transport_order = state.inner().transport_lock.lock_or_recover();
        playback::get_playback_state(state)
    }
}

/// Background pre-render: starts rendering right after an edit without waiting for playback;
/// the user can play already rendered content at any time while rendering continues.
#[tauri::command(rename_all = "camelCase")]
pub async fn start_background_render(app: tauri::AppHandle) -> serde_json::Value {
    // async + spawn_blocking: the body clones the whole timeline, hashes render keys of all
    // clips and takes the global cache lock, which would stall the message pump if inline.
    // The breadcrumb is logged **before** dispatch (it records what the user triggered, and
    // `[ui] action=start_background_render` must stay in crash logs). The task boundary also
    // turns a panic into JoinError (same semantics as guard_command).
    common::breadcrumb("start_background_render");
    tauri::async_runtime::spawn_blocking(move || playback::start_background_render(app))
        .await
        .unwrap_or_else(|error| {
            serde_json::json!({
                "ok": false,
                "error": format!("start_background_render task failed: {error}"),
            })
        })
}

command! {
    /// Cancel the running background pre-render.
    pub fn cancel_background_render(app: tauri::AppHandle) -> serde_json::Value {
        playback::cancel_background_render(Some(&app))
    }
}
