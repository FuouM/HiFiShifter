use crate::state::AppState;
use hifishifter_kernel::sync::{MutexExt, RwLockExt};
use tauri::State;

pub(super) fn ping() -> serde_json::Value {
    serde_json::json!({ "ok": true, "message": "pong" })
}

pub(super) fn get_runtime_info(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::RuntimeInfoPayload {
    state.runtime_info()
}

/// About-dialog data: version, commit (null for non-git builds), dirty flag and GitHub
/// repository link (null when upstream is not GitHub; the frontend falls back to a fixed link).
///
/// The shape is defined by `hifishifter_kernel::build_info::about_payload`, the **same
/// implementation** as the plugin's `get_about_info`, so the two sides cannot drift.
pub(super) fn get_about_info() -> serde_json::Value {
    hifishifter_kernel::build_info::about_payload("standalone", crate::build_info::version())
}

pub(super) fn consume_startup_project_path(state: State<'_, AppState>) -> serde_json::Value {
    let path = state.take_pending_startup_project_path();
    serde_json::json!({ "ok": true, "path": path })
}

/// The frontend has registered its hs:external-project-open listener; earlier Opened paths
/// stay pending.
pub(super) fn mark_frontend_ready(state: State<'_, AppState>) -> serde_json::Value {
    state.mark_frontend_ready();
    serde_json::json!({ "ok": true })
}

pub(super) fn set_ui_locale(state: State<'_, AppState>, locale: String) -> serde_json::Value {
    let locale = locale.trim();
    let lower = locale.to_lowercase();
    let normalized = if locale.eq_ignore_ascii_case("zh-CN")
        || locale.eq_ignore_ascii_case("zh_CN")
        || lower.starts_with("zh")
    {
        "zh-CN".to_string()
    } else if locale.eq_ignore_ascii_case("ja-JP")
        || locale.eq_ignore_ascii_case("ja_JP")
        || lower.starts_with("ja")
    {
        "ja-JP".to_string()
    } else if locale.eq_ignore_ascii_case("ko-KR")
        || locale.eq_ignore_ascii_case("ko_KR")
        || lower.starts_with("ko")
    {
        "ko-KR".to_string()
    } else {
        // Default to en-US for unknown values.
        "en-US".to_string()
    };

    {
        let mut guard = state.ui_locale.write_or_recover();
        *guard = normalized.clone();
    }

    serde_json::json!({"ok": true, "locale": normalized})
}

pub(super) fn get_timeline_state(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    get_timeline_state_from_ref(&state)
}

pub(crate) fn get_timeline_state_from_ref(
    state: &AppState,
) -> hifishifter_kernel::models::TimelineStatePayload {
    // Build the payload under the lock: version monotonicity needs "bump + read state" to be
    // atomic; clone, unlock, build would let another thread's edit slip in and yield "old
    // content + new version" that beats the real update in the frontend. See
    // `AppState::timeline_payload`.
    let mut payload = {
        let tl = state.timeline.lock_or_recover();
        state.timeline_payload(&tl)
    };
    payload.project = Some(state.project_meta_payload());
    payload
}

/// Lightweight timeline state — skips waveform_preview, pitch_range, and
/// midi_note_data to reduce clone+serialize cost.
///
/// Currently unused by the frontend (it still polls the full `get_timeline_state`); kept as
/// the entry point for slimming the polling.
pub(super) fn get_timeline_state_lite(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    // to_payload_lite takes a reference: build under the lock, skipping a deep clone of the
    // whole TimelineState (all parameter curves).
    let mut payload = {
        let tl = state.timeline.lock_or_recover();
        state.timeline_payload_lite(&tl)
    };
    payload.project = Some(state.project_meta_payload());
    payload
}

/// Resolve whether this `set_transport` call carries seek intent into an explicit target.
/// Split out so "no intent, no seek" is assertable (see the tests at the end of the file).
///
/// `None` = do not seek; `Some(sec)` = seek to that second (negative clamped to 0).
fn resolve_seek_intent(playhead_sec: Option<f64>) -> Option<f64> {
    playhead_sec
        .filter(|value| value.is_finite())
        .map(|value| value.max(0.0))
}

pub(super) fn set_transport(
    state: State<'_, AppState>,
    playhead_sec: Option<f64>,
    bpm: Option<f64>,
) -> serde_json::Value {
    if hifishifter_kernel::log_policy::probes_enabled() {
        log::warn!(
            "set_transport(playhead_sec={:?}, bpm={:?})",
            playhead_sec,
            bpm
        );
    }
    let mut tl = state.timeline.lock_or_recover();
    let prev_bpm = tl.bpm;
    // Move the engine position only when playhead_sec is given **explicitly**. The engine
    // position is the sole authority for starting playback, and this command is also used for
    // BPM-only and anchor-only updates; an unconditional `seek_sec(tl.playhead_sec)` would
    // drag the engine to a **stale** playhead (it does not advance during playback).
    let seek_target = resolve_seek_intent(playhead_sec);
    if let Some(sec) = seek_target {
        tl.playhead_sec = sec;
    }
    if let Some(v) = bpm {
        if v.is_finite() && v > 0.0 {
            // BPM is project-affecting: checkpoint for undo.
            state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditTempo);
            // Clamp to 10-960 like tempo-map normalization / frontend clampBpm, or this could
            // write an out-of-range BPM into the tempo map's initial point.
            let clamped = v.clamp(10.0, 960.0);
            tl.bpm = clamped;
            if let Some(points) = tl.tempo_map.as_mut() {
                if let Some(first) = points.first_mut() {
                    first.bpm = clamped;
                }
            }
        }
    }

    // Keep realtime engine transport aligned **only** when this call carried an
    // explicit seek intent. BPM-only updates must not move the transport.
    if let Some(sec) = seek_target {
        state.audio_engine.seek_sec(sec);
    }
    let bpm_changed = (tl.bpm - prev_bpm).abs() > 1e-9;
    if bpm_changed {
        state.audio_engine.update_timeline(tl.clone());
    }
    let playhead = tl.playhead_sec;
    let bpm_now = tl.bpm;

    // A BPM change alters the metronome click table (time-anchored), so rebuild it; other
    // seeks leave it unchanged.
    //
    // WARNING: `drop(tl)` before refreshing: refresh_metronome_schedule re-takes the timeline
    // lock and std Mutex is not reentrant (calling it under the lock self-deadlocks).
    drop(tl);
    if bpm_changed {
        crate::commands::playback::refresh_metronome_schedule(&state);
    }

    serde_json::json!({"ok": true, "playhead_sec": playhead, "bpm": bpm_now })
}

// ===================== undo / redo =====================

pub(super) fn undo_timeline(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    state.undo_timeline()
}

pub(super) fn redo_timeline(
    state: State<'_, AppState>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    state.redo_timeline()
}

#[cfg(test)]
mod tests {
    use super::resolve_seek_intent;

    /// A BPM-only change must **not** move the engine position (else the cursor jumps back
    /// to the old start).
    #[test]
    fn a_bpm_only_update_carries_no_seek_intent() {
        assert_eq!(resolve_seek_intent(None), None);
    }

    /// An explicit seek must be honoured, with negatives clamped to 0 (no negative timeline time).
    #[test]
    fn an_explicit_playhead_is_clamped_and_forwarded() {
        assert_eq!(resolve_seek_intent(Some(12.5)), Some(12.5));
        assert_eq!(resolve_seek_intent(Some(-3.0)), Some(0.0));
        assert_eq!(resolve_seek_intent(Some(0.0)), Some(0.0));
    }

    /// Invalid readings must not become "seek to NaN" (frame counter stuck at 0 or
    /// UB-level divergence).
    #[test]
    fn a_non_finite_playhead_never_reaches_the_engine_as_nan() {
        assert_eq!(resolve_seek_intent(Some(f64::NAN)), None);
        assert_eq!(resolve_seek_intent(Some(f64::INFINITY)), None);
        assert_eq!(resolve_seek_intent(Some(f64::NEG_INFINITY)), None);
    }
}
