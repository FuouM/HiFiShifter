// Reaper project import commands:
// - open_reaper_dialog: file picker for .rpp
// - import_reaper_project: parse and import a .rpp project

use crate::reaper_import;
use crate::state::AppState;
use hifishifter_kernel::pitch_analysis;
use hifishifter_kernel::sync::MutexExt;
use std::path::Path;
use tauri::Window;

use super::core::get_timeline_state_from_ref;

fn update_window_title(window: &Window, name: &str, dirty: bool) {
    let suffix = if dirty { "*" } else { "" };
    let title = format!("HiFiShifter - {}{}", name, suffix);
    let _ = window.set_title(&title);
}

/// Shows a file picker for .rpp / .rpp-bak files.
pub(super) fn open_reaper_dialog(app: &tauri::AppHandle) -> serde_json::Value {
    let picked = {
        // Waiting for the user is not main-thread work: exclude it from slow-command timing
        // (see ExternalWaitScope).
        let _wait = crate::diagnostics::main_thread_beat::ExternalWaitScope::enter();
        crate::platform::dialog::FileDialog::new()
            .add_filter("Reaper Project", &["rpp"])
            .add_filter("Reaper Backup Project", &["rpp-bak"])
            .set_import_target(crate::platform::paths::ImportTarget::Document)
            .pick_file(app)
    };

    match picked {
        None => serde_json::json!({"ok": true, "canceled": true}),
        Some(path) => {
            serde_json::json!({"ok": true, "canceled": false, "path": path.display().to_string()})
        }
    }
}

/// Parses a Reaper project and imports it into HiFiShifter.
pub(super) fn import_reaper_project(
    state: &AppState,
    window: &Window,
    rpp_path: String,
) -> serde_json::Value {
    let path = Path::new(&rpp_path);

    // The role of MIDI items comes from the UI setting (default: pitch reference). Reading the
    // setting may hit the disk, so do it before taking the timeline lock.
    let midi_role = state
        .ui_settings_snapshot()
        .timeline_snap
        .reaper_midi_import_pitch_source();
    let mut result = match reaper_import::import_rpp(path, midi_role) {
        Ok(r) => r,
        Err(_e) => {
            let mut payload = get_timeline_state_from_ref(state);
            payload.ok = false;
            let mut json = serde_json::to_value(&payload).unwrap_or_default();
            json["ok"] = serde_json::json!(false);
            json["error"] = serde_json::json!("import_parse_failed");
            return json;
        }
    };

    // Per-take fingerprint / header probing is disk IO: do it BEFORE taking the timeline lock
    // so a big import does not hold the lock for O(takes) IO calls.
    for clip in &mut result.timeline.clips {
        crate::state::TimelineState::populate_clip_file_metadata(clip);
    }

    // Apply to AppState: merge into the existing project (no replace).
    state.begin_undo_group(Some(
        crate::state::HistoryOp::ImportProject.key().to_string(),
    ));
    {
        let mut tl = state.timeline.lock_or_recover();

        // Apply the project BPM (overwrite). Clamp to 10-960 like Tempo Map normalization so
        // an invalid BPM never reaches the project.
        if result.timeline.bpm != 120.0 || tl.tracks.is_empty() {
            tl.bpm = result.timeline.bpm.clamp(10.0, 960.0);
        }
        // If the import has no Tempo Map, keep the existing Tempo Map consistent with the BPM.
        if result.tempo_map.is_none() {
            let project_bpm = tl.bpm;
            if let Some(points) = tl.tempo_map.as_mut() {
                if let Some(first) = points.first_mut() {
                    first.bpm = project_bpm.clamp(10.0, 960.0);
                }
            }
        }

        // A .rpp with a Tempo Map (tempo/meter changes) replaces the existing one. Only the
        // project-level TEMPO/TEMPOENVEX data is a source; tempo changes inside REAPER MIDI
        // items (IGNTEMPO) do not count.
        if result.tempo_map.is_some() {
            tl.tempo_map = result.tempo_map.clone();
            tl.normalize_tempo_map();
            // The initial point is the project base record: materialize the project scale if empty.
            {
                let p = state.project.lock_or_recover();
                if let Some(points) = tl.tempo_map.as_mut() {
                    if let Some(first) = points.first_mut() {
                        if first.scale.is_none() {
                            first.scale = Some(crate::state::tempo_scale_data_from_project(&p));
                        }
                    }
                }
            }
            if let Some(first) = tl.tempo_map.as_ref().and_then(|p| p.first()) {
                tl.bpm = first.bpm.clamp(10.0, 960.0);
            }
            // Invalidate render caches (scale parts may change, and the timeline structure did).
            for clip in &tl.clips {
                hifishifter_kernel::synth_clip_cache::invalidate_clip_all_caches(&clip.id);
            }
            if let Some(handle) = state.app_handle.get() {
                crate::commands::playback::request_background_render(handle);
            }
        }

        // Merge tracks (after the existing ones) + rewrite sibling order (shared entry:
        // append_imported_tracks).
        tl.append_imported_tracks(result.timeline.tracks);

        // Merge clips (file metadata was filled outside the lock)
        for clip in result.timeline.clips {
            tl.clips.push(clip);
        }

        // Merge pitch params
        for (track_id, params) in result.timeline.params_by_root_track {
            tl.params_by_root_track.insert(track_id, params);
        }

        // Update the project length
        let max_end = tl
            .clips
            .iter()
            .map(|c| c.start_sec + c.length_sec)
            .fold(tl.project_sec, f64::max);
        tl.project_sec = max_end;

        state.audio_engine.update_timeline(tl.clone());

        // Trigger pitch analysis for imported MIDI pitch-reference clips
        let midi_root_tracks: Vec<String> = tl
            .clips
            .iter()
            .filter(|c| c.has_pitch_source())
            .filter_map(|c| tl.resolve_root_track_id(&c.track_id))
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        drop(tl);
        for root_id in &midi_root_tracks {
            pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, root_id);
        }
    }
    let _ = state.end_undo_group();

    // Update project meta
    {
        let p = &mut *state.project.lock_or_recover();
        if let Some(first) = result.tempo_map.as_ref().and_then(|points| points.first()) {
            p.beats_per_bar = first.numerator.unwrap_or(4).clamp(1, 32);
            p.time_signature_denominator = first.denominator.unwrap_or(4);
        } else {
            p.beats_per_bar = result.beats_per_bar.clamp(1, 32);
        }
        update_window_title(window, &p.name, p.dirty);
    }

    let payload = get_timeline_state_from_ref(state);
    let mut json = serde_json::to_value(&payload).unwrap_or_default();

    if !result.skipped_files.is_empty() {
        // Each take of a multi-take item may reference the same missing file; per the importer's
        // "report each hint once" rule, dedupe at the command boundary (first-seen order).
        let mut seen = std::collections::HashSet::new();
        let deduped: Vec<String> = result
            .skipped_files
            .into_iter()
            .filter(|path| seen.insert(path.clone()))
            .collect();
        json["skipped_files"] = serde_json::json!(deduped);
    }

    json
}
