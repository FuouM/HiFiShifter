// Reaper clipboard paste commands: read Reaper's "REAPERMedia" custom format from the system
// clipboard, parse it and import into the current timeline. The platform read lives in the
// shared clipboard crate (`hifishifter_clipboard::reaper_media`).

use crate::state::AppState;
use hifishifter_kernel::interchange::reaper::import as reaper_import;
use hifishifter_kernel::pitch_analysis;
use hifishifter_kernel::sync::MutexExt;

use super::core::get_timeline_state_from_ref;

/// Merges an imported curve into the existing root entry by overwriting its "non-default span".
///
/// - `imported` is a timeline-global frame array (same frame base as the root entry, 5 ms);
/// - span = first..last frame that deviates from the default; overwrite inside the span and
///   leave existing data outside it untouched;
/// - where the curve is too short, fill with the parameter default (volume=1.0, pan=0.0).
fn merge_extra_curve_entry(
    existing: &mut crate::state::TrackParamsState,
    key: &str,
    imported: &[f32],
) {
    let default_value: f32 = match key {
        "volume" | "hifigan_volume" => 1.0,
        "pan" => 0.0,
        _ => 0.0,
    };
    let Some(first) = imported
        .iter()
        .position(|v| (v - default_value).abs() > 1e-6)
    else {
        return;
    };
    let last = imported
        .iter()
        .rposition(|v| (v - default_value).abs() > 1e-6)
        .unwrap_or(first);
    let required_len = last + 1;
    let curve = existing
        .extra_curves
        .entry(key.to_string())
        .or_insert_with(|| vec![default_value; required_len]);
    if curve.len() < required_len {
        curve.resize(required_len, default_value);
    }
    curve[first..=last].copy_from_slice(&imported[first..=last]);
}

// ---------------------------------------------------------------------------
// MIDI clipboard read ("Standard MIDI File")
// ---------------------------------------------------------------------------

/// Reads "Standard MIDI File" from the system clipboard. The implementation lives in the shared
/// clipboard crate (`hifishifter_clipboard::read_standard_midi_file`) so the app and the ARA
/// plugin read the same bytes; this wrapper keeps the old name for call sites.
pub(crate) fn read_midi_clipboard() -> Result<Vec<u8>, String> {
    hifishifter_clipboard::read_standard_midi_file()
}

/// Writes a Standard MIDI File to the system clipboard ("copy MIDI"). Symmetric to the read
/// path: platform format names and branches exist only in the shared clipboard crate, so bytes
/// copied by the app and the plugin read back unchanged on the other side.
pub(crate) fn write_midi_clipboard(bytes: &[u8]) -> Result<(), String> {
    hifishifter_clipboard::write_standard_midi_file(bytes)
}

/// Whether the system clipboard holds parseable "REAPERMedia" data.
pub(super) fn has_reaper_clipboard() -> bool {
    // Answer from the cache while the sequence number is unchanged, to avoid reopening the
    // clipboard.
    if let Some(cache) = hifishifter_clipboard::system_clipboard::read_clipboard_cache_if_current()
    {
        return cache.reaper_available;
    }
    hifishifter_clipboard::reaper_media::read_reaper_media().is_ok()
}

/// Pastes Reaper clipboard data into the selected track. The MIDI clipboard is no longer
/// handled automatically; the frontend should first detect a Standard MIDI File via
/// `read_midi_clipboard_to_memory` and show the unified import dialog.
pub(super) fn paste_reaper_clipboard(
    state: &AppState,
    _selection_start_frame: Option<usize>,
    _selection_max_frames: Option<usize>,
) -> serde_json::Value {
    // REAPERMedia clipboard
    let data = match hifishifter_clipboard::reaper_media::read_reaper_media() {
        Ok(d) => d,
        Err(e) => {
            return serde_json::json!({"ok": false, "error": e});
        }
    };

    // Read playhead, selected track, track order and BPM from the current timeline
    let (
        playhead_sec,
        selected_track_idx,
        ordered_track_ids,
        ordered_track_volumes,
        project_bpm,
        next_track_order,
    ) = {
        let tl = state.timeline.lock_or_recover();

        // Track display order = Vec order (normalize_track_vec invariant, DFS). TRACKSKIP
        // offsets map onto the "selected track and below" display sequence.
        let ordered: Vec<String> = tl.tracks.iter().map(|t| t.id.clone()).collect();
        // ENVSEG VOLENV2 relativization divisor = chained effective fader gain (root x parent x
        // child, as in the render-side compute_track_gains), not the child's own fader.
        let volumes: Vec<f32> = tl
            .tracks
            .iter()
            .map(|t| tl.effective_track_volume(&t.id))
            .collect();

        // Index of the selected track
        let sel_idx = tl
            .selected_track_id
            .as_ref()
            .and_then(|sel| ordered.iter().position(|id| id == sel))
            .unwrap_or(0);

        // Start order for auto-created tracks: order may be sparse, so take the larger of the
        // monotonic counter and (max existing order + 1); new tracks land at the end.
        let next_track_order = tl
            .next_track_order
            .max(tl.tracks.iter().map(|t| t.order).max().unwrap_or(0) + 1);

        (
            tl.playhead_sec,
            sel_idx,
            ordered,
            volumes,
            tl.bpm,
            next_track_order,
        )
    };

    // Parse and convert
    let midi_role = state
        .ui_settings_snapshot()
        .timeline_snap
        .reaper_midi_import_pitch_source();
    let result = match reaper_import::import_reaper_clipboard(
        &data,
        playhead_sec,
        selected_track_idx,
        &ordered_track_ids,
        &ordered_track_volumes,
        project_bpm,
        next_track_order,
        midi_role,
    ) {
        Ok(r) => r,
        Err(e) => {
            return serde_json::json!({"ok": false, "error": format!("parse_failed: {}", e)});
        }
    };

    // Tracks that need compose_enabled
    let tracks_needing_compose: Vec<String> = result
        .timeline
        .params_by_root_track
        .keys()
        .filter(|tid| {
            result
                .timeline
                .params_by_root_track
                .get(*tid)
                .and_then(|p| p.pending_pitch_offset.as_ref())
                .map(|offsets| offsets.iter().any(|&v| v.abs() > 1e-6))
                .unwrap_or(false)
        })
        .cloned()
        .collect();

    // Per-take fingerprint / header probing is disk IO: clone and fill BEFORE taking the
    // timeline lock so no O(takes) IO happens under it.
    let prepared_clips: Vec<_> = result
        .timeline
        .clips
        .iter()
        .map(|clip| {
            let mut c = clip.clone();
            crate::state::TimelineState::populate_clip_file_metadata(&mut c);
            c
        })
        .collect();

    // Apply to AppState
    state.begin_undo_group(Some(
        crate::state::HistoryOp::PasteObjects.key().to_string(),
    ));
    {
        let mut tl = state.timeline.lock_or_recover();

        // New tracks: merge into the existing timeline (order = existing root count) and
        // rewrite sibling order (shared entry: append_imported_tracks).
        tl.append_imported_tracks(result.timeline.tracks.clone());

        // Merge clips (file metadata was filled outside the lock)
        for c in prepared_clips {
            tl.clips.push(c);
        }

        // Merge pitch params (pending_pitch_offset merges into an existing entry). Curve keys
        // (volume/pan) merge into the existing root entry by non-default-span overwrite; the
        // paste target may be a child track, so curves/pending always go to its root track.
        for (track_id, new_params) in &result.timeline.params_by_root_track {
            let root_id = tl
                .resolve_root_track_id(track_id)
                .unwrap_or_else(|| track_id.clone());
            if let Some(existing) = tl.params_by_root_track.get_mut(&root_id) {
                // Track already has pitch data: only set the pending offset
                if let Some(ref offsets) = new_params.pending_pitch_offset {
                    existing.pending_pitch_offset = Some(offsets.clone());
                }
                // Envelope promotion / ENVSEG segment curves: overwrite the imported non-default
                // span (existing user automation outside it is untouched).
                for (key, imported) in &new_params.extra_curves {
                    merge_extra_curve_entry(existing, key, imported);
                }
            } else {
                tl.params_by_root_track.insert(root_id, new_params.clone());
            }
        }

        // Enable compose_enabled for tracks with a pitch offset
        for track in &mut tl.tracks {
            if tracks_needing_compose.contains(&track.id) && !track.compose_enabled {
                track.compose_enabled = true;
            }
        }

        // Update the project length (if needed)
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

    let payload = get_timeline_state_from_ref(state);
    let mut json = serde_json::to_value(&payload).unwrap_or_default();

    // The frontend uses created_clip_ids to replace the selection with all imported Clips and
    // move the playhead to the rightmost end. All imported clip/track ids are freshly generated,
    // so result.timeline is the "created set". It serves two frontend paths: the clipboard
    // fallback (paste_timeline_clipboard forwards here without HiFiShifter data) and the piano
    // roll's direct REAPERMedia paste.
    json["created_clip_ids"] = serde_json::json!(result
        .timeline
        .clips
        .iter()
        .map(|clip| clip.id.clone())
        .collect::<Vec<_>>());
    json["created_track_ids"] = serde_json::json!(result
        .timeline
        .tracks
        .iter()
        .map(|track| track.id.clone())
        .collect::<Vec<_>>());

    if !result.skipped_files.is_empty() {
        json["skipped_files"] = serde_json::json!(result.skipped_files);
    }

    json
}
