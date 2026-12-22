// Read/write commands for UI settings (theme, inference device, default stretch algorithm...).
//
// `get_ui_settings` (read) and `save_ui_settings` (write) push `ort_ep` / `ort_device_key` to
// the three ONNX model modules. Pushing destroys and rebuilds all ORT sessions (expensive:
// CoreML recompiles one model in 0.4-1.2 s), so `apply_ort_ep_settings()` dedupes and rebuilds
// only when a value really changed.

use crate::state::AppState;
use hifishifter_kernel::config::UiSettings;
use hifishifter_kernel::sync::MutexExt;
use tauri::State;

/// Merges a partial patch from the frontend onto the existing settings (pure, testable).
/// The deep-merge allowlist and implementation live only in
/// `hifishifter_kernel::editor::settings`, shared by the app and the plugin; this forwards.
pub(crate) fn merge_ui_settings_patch(
    base: serde_json::Value,
    patch: &serde_json::Value,
) -> serde_json::Value {
    hifishifter_kernel::editor::settings::merge(base, patch)
}

pub(super) fn get_ui_settings(state: State<'_, AppState>) -> UiSettings {
    let mut settings = if let Some(dir) = state.config_dir.get() {
        hifishifter_kernel::config::load_ui_settings(dir)
    } else {
        UiSettings::default()
    };
    settings.normalize_split_transition();
    settings.normalize_time_display();
    // Normalize render-cache settings on read-back too: hand-broken values (out-of-range
    // capacity / invalid enum) must not be shown to or written back by the frontend.
    settings.render_cache = settings.render_cache.normalized();
    settings.channel_import_policy = settings.channel_import_policy.normalized();
    // Push to process-level consumers (ONNX sessions / stretch defaults / import policy /
    // render cache). A no-op when values are unchanged, so repeated reads rebuild no session.
    hifishifter_kernel::ui_settings_apply::apply(&settings);
    // App-only: the plugin has no background render queue and no in-process settings cache.
    crate::render_scheduler::RENDER_SCHEDULER
        .auto_enabled
        .store(
            settings.auto_background_render,
            std::sync::atomic::Ordering::Relaxed,
        );
    // Refresh the in-process cache so drag hot paths (ripple/split options) read without disk IO
    state.store_ui_settings_cache(&settings);
    settings
}

pub(super) fn save_ui_settings(
    state: State<'_, AppState>,
    settings_value: serde_json::Value,
) -> serde_json::Value {
    // The frontend may send only changed fields. Deserializing a partial object directly would
    // reset unsent fields to serde defaults and overwrite other disk settings, so merge at JSON
    // level onto the existing settings first.
    //
    // The merge must happen inside the lock: a base loaded separately before saving could
    // overwrite UI fields the plugin process saved in between (cross-process loss). The kernel's
    // update_ui_settings_with does read-base -> merge -> write under one cross-process file lock;
    // prev/final values are captured inside it.
    let mut prev_settings = UiSettings::default();
    let settings = match state.config_dir.get() {
        Some(dir) => {
            let prev_ref = &mut prev_settings;
            hifishifter_kernel::config::update_ui_settings_with(dir, |current| {
                *prev_ref = current.clone();
                let merged_value = match serde_json::to_value(&current) {
                    Ok(base) => merge_ui_settings_patch(base, &settings_value),
                    Err(_) => settings_value.clone(),
                };
                let mut merged: UiSettings =
                    serde_json::from_value(merged_value).unwrap_or_else(|_| current.clone());
                merged.normalize_split_transition();
                merged.normalize_time_display();
                merged.render_cache = merged.render_cache.normalized();
                merged.channel_import_policy = merged.channel_import_policy.normalized();
                merged
            })
        }
        None => {
            // No config dir (tests / degraded env): merge onto defaults, push to consumers only.
            let base =
                serde_json::to_value(UiSettings::default()).unwrap_or(serde_json::Value::Null);
            let merged_value = match base {
                serde_json::Value::Null => settings_value.clone(),
                base => merge_ui_settings_patch(base, &settings_value),
            };
            let mut merged: UiSettings =
                serde_json::from_value(merged_value).unwrap_or_else(|_| UiSettings::default());
            merged.normalize_split_transition();
            merged.normalize_time_display();
            merged.render_cache = merged.render_cache.normalized();
            merged.channel_import_policy = merged.channel_import_policy.normalized();
            merged
        }
    };
    // Push to process-level consumers; the return value says what really changed.
    let applied = hifishifter_kernel::ui_settings_apply::apply(&settings);
    // Refresh the in-process cache for drag hot paths (ripple/split options).
    state.store_ui_settings_cache(&settings);
    crate::render_scheduler::RENDER_SCHEDULER
        .auto_enabled
        .store(
            settings.auto_background_render,
            std::sync::atomic::Ordering::Relaxed,
        );

    // The kernel reports device changes deduped by (ep, device_id): comparing only the EP string
    // would silently miss "switch GPU" (device_id only).
    let ep_changed = applied.inference_device_changed;

    // Changing the global stretch defaults only affects the current project when
    // the project inherits the corresponding setting. Compute the effective value
    // so unrelated global edits (e.g. theme-only saves) do not invalidate renders.
    let effective_stretch_changed = {
        let project = state.project.lock_or_recover();
        let algorithm_before = project
            .stretch_algorithm_override
            .unwrap_or(prev_settings.default_stretch_algorithm);
        let algorithm_after = project
            .stretch_algorithm_override
            .unwrap_or(settings.default_stretch_algorithm);
        let mel_before = project
            .hifigan_mel_stretch_override
            .unwrap_or(prev_settings.default_hifigan_mel_stretch);
        let mel_after = project
            .hifigan_mel_stretch_override
            .unwrap_or(settings.default_hifigan_mel_stretch);
        algorithm_before != algorithm_after || mel_before != mel_after
    };

    if ep_changed || effective_stretch_changed {
        let timeline = state.timeline.lock_or_recover().clone();
        for clip in &timeline.clips {
            hifishifter_kernel::synth_clip_cache::invalidate_clip_all_caches(&clip.id);
        }
        state.audio_engine.update_timeline(timeline);
        if let Some(handle) = state.app_handle.get() {
            crate::render_scheduler::request_render(handle);
        }
    }

    // Swing shapes the metronome click expansion (odd weak-grid offset): rebuild the click table
    // on change so metronome and ruler agree, live during playback.
    if prev_settings.timeline_snap.swing_enabled != settings.timeline_snap.swing_enabled
        || prev_settings.timeline_snap.swing_percent != settings.timeline_snap.swing_percent
    {
        crate::commands::playback::refresh_metronome_schedule(&state);
    }

    serde_json::json!({ "ok": true })
}

// ── Frontend prefs (formerly localStorage `hifishifter.*` keys) ─────────────
//
// Stored apart from the `ui` field: `save_ui_settings` sub-key-merges allowlisted keys, so
// prefs mixed in would be wiped wholesale by a one-switch partial save (see `AppConfig`).
// Only `frontendPrefs` is read/written here, so the two write paths do not interfere.

/// Degrades to an empty set when the config dir is unavailable: failing to store prefs must not
/// stop the UI from starting.
fn prefs_dir(state: &State<'_, AppState>) -> Option<std::path::PathBuf> {
    state.config_dir.get().cloned()
}

pub(super) fn ui_kv_dump(state: State<'_, AppState>) -> std::collections::BTreeMap<String, String> {
    match prefs_dir(&state) {
        Some(dir) => hifishifter_kernel::config::load_frontend_prefs(&dir),
        None => Default::default(),
    }
}

pub(super) fn ui_kv_put(
    state: State<'_, AppState>,
    patch: std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    match prefs_dir(&state) {
        Some(dir) => hifishifter_kernel::config::save_frontend_prefs(&dir, &patch),
        // Same as dump/delete: with no config dir return an EMPTY map. The frontend treats the
        // result as the effective prefs; echoing `patch` would fake a successful write.
        None => {
            log::warn!("ui_kv_put: config dir unavailable; prefs not persisted");
            Default::default()
        }
    }
}

pub(super) fn ui_kv_delete(
    state: State<'_, AppState>,
    keys: Vec<String>,
) -> std::collections::BTreeMap<String, String> {
    match prefs_dir(&state) {
        Some(dir) => hifishifter_kernel::config::delete_frontend_prefs(&dir, &keys),
        None => Default::default(),
    }
}

#[cfg(test)]
mod tests;
