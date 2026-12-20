// VocalShifter project import commands:
// - open_vocalshifter_dialog: file picker
// - import_vocalshifter_project: parse and import a .vshp/.vsp project

use crate::state::AppState;
use crate::vocalshifter_import;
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

/// Shows a file picker for .vshp / .vsp files.
pub(super) fn open_vocalshifter_dialog(app: &tauri::AppHandle) -> serde_json::Value {
    let picked = {
        // Waiting for the user is not main-thread work: exclude it from slow-command timing
        // (see ExternalWaitScope).
        let _wait = crate::diagnostics::main_thread_beat::ExternalWaitScope::enter();
        crate::platform::dialog::FileDialog::new()
            .add_filter("VocalShifter Project", &["vshp", "vsp"])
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

/// Parses a VocalShifter project and imports it into HiFiShifter.
///
/// Returns a JSON object with the timeline data. On failure `ok=false` with an `error` field.
/// Skipped files are listed in a `skipped_files` array.
pub(super) fn import_vocalshifter_project(
    state: &AppState,
    window: &Window,
    vsp_path: String,
) -> serde_json::Value {
    let path = Path::new(&vsp_path);

    // Read the file
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(_e) => {
            let mut payload = get_timeline_state_from_ref(state);
            payload.ok = false;
            let mut json = serde_json::to_value(&payload).unwrap_or_default();
            json["ok"] = serde_json::json!(false);
            json["error"] = serde_json::json!("import_read_failed");
            return json;
        }
    };

    // Directory of the .vshp/.vsp, to resolve relative paths
    let vsp_dir = path.parent().unwrap_or_else(|| Path::new("."));

    // Parse and convert
    let mut result = match vocalshifter_import::import_vsp(&data, vsp_dir) {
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

    // The VocalShifter format carries no channel info, so apply the import channel policy
    // (fold "fake stereo" to mono so rendering takes the mono path). The decision may decode
    // audio: do it before taking the timeline lock, the serialization point of all commands and
    // UI polling. REAPER import has an authoritative CHANMODE field and does not go through here.
    let converted_takes =
        hifishifter_kernel::channel_policy::apply_policy_to_clips(&mut result.timeline.clips);
    if converted_takes > 0 {
        log::info!("[import_vocalshifter] channel policy folded {converted_takes} take(s) to mono");
    }

    // Per-take fingerprint / header probing is disk IO: do it BEFORE taking the timeline lock.
    for clip in &mut result.timeline.clips {
        crate::state::TimelineState::populate_clip_file_metadata(clip);
    }

    // Apply to AppState: merge into the existing project (no replace).
    {
        let mut tl = state.timeline.lock_or_recover();
        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportVocalShifter);

        // Adopt the project BPM if the existing project is empty or the import's BPM is
        // non-default; clamp to 10-960 like Tempo Map normalization.
        if result.timeline.bpm != 120.0 || tl.tracks.is_empty() {
            tl.bpm = result.timeline.bpm.clamp(10.0, 960.0);
            // With a Tempo Map, keep the project BPM equal to the 0-point.
            if let Some(points) = tl.tempo_map.as_mut() {
                if let Some(first) = points.first_mut() {
                    first.bpm = result.timeline.bpm.clamp(10.0, 960.0);
                }
            }
        }

        // Merge tracks (after the existing ones) + rewrite sibling order (append_imported_tracks).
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

    // Update project meta
    {
        let p = &mut *state.project.lock_or_recover();
        p.beats_per_bar = result.beats_per_bar.clamp(1, 32);
        update_window_title(window, &p.name, p.dirty);
    }

    let payload = get_timeline_state_from_ref(state);
    let mut json = serde_json::to_value(&payload).unwrap_or_default();

    if !result.skipped_files.is_empty() {
        json["skipped_files"] = serde_json::json!(result.skipped_files);
    }

    json
}
