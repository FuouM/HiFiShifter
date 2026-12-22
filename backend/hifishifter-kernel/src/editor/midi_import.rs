//! MIDI import commands: parse, compute the frame window, write `pitch_edit`; shared by the
//! standalone app and the ARA plugin.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/midi_import.md

use crate::error_code::ErrorCode;
use crate::sync::MutexExt;
use std::collections::VecDeque;
use std::sync::Mutex;

use super::{ParamHost, ParamSelectionWindow, SelectionFrameRange};
use crate::midi_import::{self, MidiTrackInfo};
use crate::state::{HistoryOp, PitchAnalysisAlgo, TimelineState, Track};

fn midi_log(message: impl AsRef<str>) {
    // Failures/rejections must stay visible: this line is the first thing seen in a bug report.
    log::error!("[midi_import] {}", message.as_ref());
}

/// Success-path readout: not an error, so it must not use `log::error!`.
fn midi_success(message: impl AsRef<str>) {
    log::debug!("[midi_import] {}", message.as_ref());
}

/// Memory cache cap for clipboard MIDI payloads (entries).
pub const CLIPBOARD_MIDI_CACHE_MAX: usize = 16;

/// Minimal host boundary for MIDI import. Everything but the clipboard cache reuses
/// [`ParamHost`]: `timeline` reads curves, `checkpoint_timeline` records undo steps,
/// `publish_timeline` hands results to each consumer.
pub trait MidiImportHost: ParamHost {
    /// Clipboard MIDI payload cache. App and plugin each hold an LRU of the same shape.
    fn clipboard_midi(&self) -> &Mutex<VecDeque<(String, Vec<u8>)>>;
}

/// Reads a clipboard MIDI payload without consuming it (taken after the import completes).
pub fn peek_clipboard_midi(host: &impl MidiImportHost, guid: &str) -> Option<Vec<u8>> {
    let cache = host.clipboard_midi().lock_or_recover();
    cache
        .iter()
        .find(|(key, _)| key == guid)
        .map(|(_, bytes)| bytes.clone())
}

pub fn take_clipboard_midi(host: &impl MidiImportHost, guid: &str) {
    let mut cache = host.clipboard_midi().lock_or_recover();
    if let Some(pos) = cache.iter().position(|(key, _)| key == guid) {
        cache.remove(pos);
    }
}

/// Stores a clipboard MIDI payload, evicting in **insertion order**, keeping at most
/// [`CLIPBOARD_MIDI_CACHE_MAX`]. Not a HashMap: its arbitrary order could evict the entry just
/// inserted.
pub fn put_clipboard_midi(host: &impl MidiImportHost, guid: String, bytes: Vec<u8>) {
    let mut cache = host.clipboard_midi().lock_or_recover();
    if let Some(pos) = cache.iter().position(|(key, _)| *key == guid) {
        cache.remove(pos);
    }
    cache.push_back((guid, bytes));
    while cache.len() > CLIPBOARD_MIDI_CACHE_MAX {
        cache.pop_front();
    }
}

/// Resolves a MIDI source: a file path or a clipboard GUID.
///
/// Returns `(MidiParseResult, Option<display name>)`; the name is set only for file sources
/// (the file stem).
pub fn resolve_midi_source(
    host: &impl MidiImportHost,
    midi_path: Option<&String>,
    clipboard_guid: Option<&str>,
    fallback_bpm: Option<f64>,
) -> Result<(midi_import::MidiParseResult, Option<String>), String> {
    if let Some(guid) = clipboard_guid {
        if guid.is_empty() {
            return Err(ErrorCode::InvalidGuid.code().to_string());
        }
        let bytes = peek_clipboard_midi(host, guid)
            .ok_or_else(|| "midi_clipboard_guid_not_found".to_string())?;
        let result = midi_import::parse_midi_bytes(&bytes, fallback_bpm)?;
        Ok((result, None))
    } else if let Some(path) = midi_path {
        if path.is_empty() {
            return Err(ErrorCode::FileNotFound.code().to_string());
        }
        let p = std::path::Path::new(path.as_str());
        if !p.exists() {
            return Err(ErrorCode::FileNotFound.code().to_string());
        }
        let file_stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());
        let result = midi_import::parse_midi_file(p, fallback_bpm)?;
        Ok((result, file_stem))
    } else {
        Err(ErrorCode::NoSourceSpecified.code().to_string())
    }
}

/// Sets the project BPM and, when a tempo map exists, syncs its position-0 point (keeps the
/// fallback consistent).
pub fn set_project_bpm_syncing_tempo_map(tl: &mut TimelineState, bpm: f64) {
    let clamped = bpm.clamp(10.0, 960.0);
    tl.bpm = clamped;
    if let Some(points) = tl.tempo_map.as_mut() {
        if let Some(first) = points.first_mut() {
            first.bpm = clamped;
        }
    }
}

/// The target root track must be composing and have a pitch-analysis algorithm; otherwise the
/// written curve has no consumer.
pub fn validate_midi_import_target(track: &Track) -> Result<(), &'static str> {
    if !track.compose_enabled {
        return Err(ErrorCode::PitchRequiresCompose.code());
    }

    if matches!(track.pitch_analysis_algo, PitchAnalysisAlgo::None) {
        return Err(ErrorCode::PitchRequiresAlgo.code());
    }

    Ok(())
}

pub fn get_midi_tracks(
    host: &impl MidiImportHost,
    midi_path: String,
    clipboard_guid: Option<String>,
) -> serde_json::Value {
    midi_log(format!(
        "get_midi_tracks: path={midi_path} clipboard_guid={:?}",
        clipboard_guid
    ));

    let parse_result = match resolve_midi_source(
        host,
        Some(&midi_path).filter(|s| !s.is_empty()),
        clipboard_guid.as_deref(),
        None,
    ) {
        Ok((r, _)) => r,
        Err(e) => {
            midi_log(format!("get_midi_tracks: error={e}"));
            return serde_json::json!({"ok": false, "error": e});
        }
    };

    let tracks_with_notes: Vec<&MidiTrackInfo> = parse_result
        .tracks
        .iter()
        .filter(|t| t.note_count > 0)
        .collect();

    midi_log(format!(
        "get_midi_tracks: parsed tracks_total={} tracks_with_notes={}",
        parse_result.tracks.len(),
        tracks_with_notes.len()
    ));

    serde_json::json!({
        "ok": true,
        "tracks": tracks_with_notes,
        "initial_bpm": parse_result.initial_bpm,
        "has_bpm": parse_result.has_tempo,
        "has_time_signature": !parse_result.time_signature_events.is_empty(),
        "has_key_signature": !parse_result.key_signature_events.is_empty(),
        "tempo_point_count": parse_result.tempo_events.len(),
        "time_signature_count": parse_result.time_signature_events.len(),
        "key_signature_count": parse_result.key_signature_events.len(),
    })
}

/// Stores the system clipboard's "Standard MIDI File" bytes in the memory cache and parses
/// them. No temporary file. Returns the GUID, track list and initial BPM for the frontend
/// dialog; the raw bytes stay cached and later import commands refer to them by GUID.
///
/// `midi_data` is what the platform layer read: any read failure folds into
/// `midi_clipboard_empty` and the real cause goes only to the log.
pub fn read_midi_clipboard_to_memory(
    host: &impl MidiImportHost,
    midi_data: Result<Vec<u8>, String>,
) -> serde_json::Value {
    midi_log("read_midi_clipboard_to_memory: start");

    let midi_data = match midi_data {
        Ok(data) => data,
        Err(e) => {
            midi_log(format!(
                "read_midi_clipboard_to_memory: clipboard_error={e}"
            ));
            return serde_json::json!({"ok": false, "error": ErrorCode::MidiClipboardEmpty.code()});
        }
    };

    if midi_data.is_empty() {
        midi_log("read_midi_clipboard_to_memory: clipboard_empty");
        return serde_json::json!({"ok": false, "error": ErrorCode::MidiClipboardEmpty.code()});
    }

    // GUID = blake3 hash (first 8 bytes -> 16 hex digits)
    let hash = blake3::hash(&midi_data);
    let guid: String = hash.as_bytes()[..8]
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect();

    midi_log(format!("read_midi_clipboard_to_memory: guid={guid}"));

    let parse_result = match midi_import::parse_midi_bytes(&midi_data, None) {
        Ok(r) => r,
        Err(e) => {
            midi_log(format!("read_midi_clipboard_to_memory: parse_error={e}"));
            return serde_json::json!({"ok": false, "error": format!("midi_parse_error: {}", e)});
        }
    };

    put_clipboard_midi(host, guid.clone(), midi_data);

    let tracks_with_notes: Vec<&MidiTrackInfo> = parse_result
        .tracks
        .iter()
        .filter(|t| t.note_count > 0)
        .collect();

    midi_log(format!(
        "read_midi_clipboard_to_memory: parsed tracks_total={} tracks_with_notes={} initial_bpm={:.2}",
        parse_result.tracks.len(),
        tracks_with_notes.len(),
        parse_result.initial_bpm
    ));

    serde_json::json!({
        "ok": true,
        "guid": guid,
        "tracks": tracks_with_notes,
        "initial_bpm": parse_result.initial_bpm,
        "has_bpm": parse_result.has_tempo,
        "has_time_signature": !parse_result.time_signature_events.is_empty(),
        "has_key_signature": !parse_result.key_signature_events.is_empty(),
        "tempo_point_count": parse_result.tempo_events.len(),
        "time_signature_count": parse_result.time_signature_events.len(),
        "key_signature_count": parse_result.key_signature_events.len(),
    })
}

/// All parameters of `import_midi_to_pitch` (camelCase shape of the frontend
/// `importMidiToPitch`).
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportMidiToPitchRequest {
    #[serde(default)]
    pub midi_path: String,
    #[serde(default)]
    pub track_indices: Vec<usize>,
    #[serde(default)]
    pub selection_ranges: Option<Vec<SelectionFrameRange>>,
    #[serde(default)]
    pub fill_gaps: Option<bool>,
    #[serde(default)]
    pub note_bpm_mode: Option<String>,
    #[serde(default)]
    pub specified_bpm: Option<f64>,
    #[serde(default)]
    pub import_midi_bpm_as_project: Option<bool>,
    #[serde(default)]
    pub clipboard_guid: Option<String>,
    #[serde(default)]
    pub close_leading_gap: Option<bool>,
}

/// Writes the notes of the chosen MIDI tracks into the selected root track's `pitch_edit`.
///
/// - Uses the project BPM as the tempo fallback.
/// - The offset is the cursor position or the first selection start in seconds; the **first
///   note aligns to that offset** (whole-block shift).
/// - Multi-range selections: only frames inside some range are written, gaps keep their value
///   (see the mask rollback below).
pub fn import_midi_to_pitch(
    host: &impl MidiImportHost,
    request: ImportMidiToPitchRequest,
) -> serde_json::Value {
    let ImportMidiToPitchRequest {
        midi_path,
        track_indices,
        selection_ranges,
        fill_gaps,
        note_bpm_mode,
        specified_bpm,
        import_midi_bpm_as_project,
        clipboard_guid,
        close_leading_gap,
    } = request;
    midi_log(format!(
        "import_midi_to_pitch: path={} clipboard_guid={:?} track_indices={:?} selection_ranges={:?} fill_gaps={:?} note_bpm_mode={:?} specified_bpm={:?} import_midi_bpm_as_project={:?} close_leading_gap={:?}",
        midi_path, clipboard_guid, track_indices, selection_ranges, fill_gaps, note_bpm_mode, specified_bpm, import_midi_bpm_as_project, close_leading_gap
    ));

    // Briefly lock to read bpm / playhead; parse the MIDI from disk outside the lock. This
    // command runs on the main thread, so parsing under the lock would freeze every other
    // command and UI polling.
    let (project_bpm, playhead_sec, frame_period_ms_raw) = {
        let tl = host.timeline().lock_or_recover();
        (tl.bpm, tl.playhead_sec, tl.frame_period_ms().max(0.1))
    };

    // Project BPM is the fallback tempo (same as the Reaper clipboard path).
    let parse_result = match resolve_midi_source(
        host,
        Some(&midi_path).filter(|s| !s.is_empty()),
        clipboard_guid.as_deref(),
        Some(project_bpm),
    ) {
        Ok((r, _)) => r,
        Err(e) => {
            midi_log(format!("import_midi_to_pitch: parse_error={e}"));
            return serde_json::json!({"ok": false, "error": e});
        }
    };

    let mut tl = host.timeline().lock_or_recover();

    let initial_bpm = parse_result.initial_bpm;

    // -- BPM import and remapping --
    let import_as_project = import_midi_bpm_as_project.unwrap_or(false);
    if import_as_project {
        set_project_bpm_syncing_tempo_map(&mut tl, initial_bpm);
        midi_log(format!(
            "import_midi_to_pitch: set_project_bpm from {project_bpm} to {initial_bpm}"
        ));
    }

    let mode = note_bpm_mode.as_deref().unwrap_or("midi");
    let target_bpm: Option<f64> = match mode {
        "project" => {
            if import_as_project {
                None // project BPM was set to the MIDI BPM: treat as the MIDI's own BPM
            } else {
                Some(project_bpm)
            }
        }
        "specified" => specified_bpm.filter(|&b| b > 0.0 && b.is_finite()),
        _ => None, // "midi" mode: no remapping
    };

    // Collect the notes to write: merge the notes of all selected tracks.
    let mut notes: Vec<midi_import::MidiNoteEvent> = {
        let mut all: Vec<midi_import::MidiNoteEvent> = if track_indices.is_empty() {
            // No track given: merge all tracks.
            parse_result.track_notes.into_iter().flatten().collect()
        } else {
            track_indices
                .iter()
                .filter_map(|&idx| parse_result.track_notes.get(idx))
                .flatten()
                .cloned()
                .collect()
        };
        if all.is_empty() {
            midi_log("import_midi_to_pitch: no_notes_in_track");
            return serde_json::json!({"ok": false, "error": ErrorCode::NoNotesInTrack.code()});
        }
        all.sort_by(|a, b| {
            a.start_sec
                .partial_cmp(&b.start_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        all
    };

    // Apply the BPM remap.
    if let Some(tbpm) = target_bpm {
        let scale = initial_bpm / tbpm;
        midi_log(format!(
            "import_midi_to_pitch: bpm_remap initial_bpm={initial_bpm:.2} target_bpm={tbpm:.2} scale={scale:.6}"
        ));
        for note in &mut notes {
            note.start_sec *= scale;
            note.end_sec *= scale;
        }
    }

    midi_log(format!(
        "import_midi_to_pitch: notes_selected={} first_start={:.3} last_end={:.3}",
        notes.len(),
        notes.first().map(|n| n.start_sec).unwrap_or(0.0),
        notes.last().map(|n| n.end_sec).unwrap_or(0.0),
    ));

    // Resolve the target track.
    let Some(selected_track_id) = tl.selected_track_id.clone() else {
        midi_log("import_midi_to_pitch: no_pitch_line_selected (selected_track_id missing)");
        return serde_json::json!({"ok": false, "error": ErrorCode::NoPitchLineSelected.code()});
    };

    let Some(root_track_id) = tl.resolve_root_track_id(&selected_track_id) else {
        midi_log(format!(
            "import_midi_to_pitch: no_pitch_line_selected (resolve_root_track_id failed for selected_track_id={})",
            selected_track_id
        ));
        return serde_json::json!({"ok": false, "error": ErrorCode::NoPitchLineSelected.code()});
    };

    let Some(root_track) = tl.tracks.iter().find(|track| track.id == root_track_id) else {
        midi_log(format!(
            "import_midi_to_pitch: no_pitch_line_selected (root_track missing root_track_id={})",
            root_track_id
        ));
        return serde_json::json!({"ok": false, "error": ErrorCode::NoPitchLineSelected.code()});
    };

    if let Err(error) = validate_midi_import_target(root_track) {
        midi_log(format!(
            "import_midi_to_pitch: validation_failed error={error}"
        ));
        return serde_json::json!({"ok": false, "error": error});
    }

    tl.ensure_params_for_root(&root_track_id);
    let frame_period_ms = tl.frame_period_ms().max(0.1);

    // The authority path's undo checkpoint is pushed by `write_authority_frames` outside the
    // lock (it re-takes the timeline lock), so only the legacy path checkpoints here.
    if !host.uses_param_authority() {
        host.checkpoint_timeline(&tl, HistoryOp::ImportMidi);
    }

    let Some(entry) = tl.params_by_root_track.get_mut(&root_track_id) else {
        midi_log(format!(
            "import_midi_to_pitch: params_missing root_track_id={}",
            root_track_id
        ));
        return serde_json::json!({"ok": false, "error": ErrorCode::ParamsMissing.code()});
    };

    // Keep the pre-import curve: the authority path diffs against it (see `pitch_write_window`).
    let before_curve = entry.pitch_edit.clone();

    // Alignment offset and write range. Multi-range: the offset still uses the first range
    // start and the write range ends at the last range end; a mask rollback afterwards
    // restores gap frames so the import never fills the gap between ranges.
    let close_gap = close_leading_gap.unwrap_or(true);
    let first_start = notes
        .iter()
        .map(|n| n.start_sec)
        .fold(f64::INFINITY, f64::min);
    let selection_window = ParamSelectionWindow::new(selection_ranges.clone(), None, None);
    let (align_offset, clamp_range_end) = if let Some(sel_start) = selection_window.origin() {
        let offset_sec = (sel_start as f64 * frame_period_ms_raw) / 1000.0;
        let ao = if close_gap {
            offset_sec - first_start
        } else {
            offset_sec
        };
        let max_frame = selection_window
            .end_bound()
            .unwrap_or(usize::MAX)
            .min(entry.pitch_edit.len());
        midi_log(format!(
            "import_midi_to_pitch: selection mode offset_sec={:.3} align_offset={:.3} clamp_len={} close_gap={} multi_range={}",
            offset_sec,
            ao,
            max_frame,
            close_gap,
            !selection_window.is_empty() && selection_ranges.is_some()
        ));
        (ao, Some(max_frame))
    } else {
        let ao = if close_gap {
            playhead_sec - first_start
        } else {
            playhead_sec
        };
        midi_log(format!(
            "import_midi_to_pitch: playhead mode offset_sec={:.3} align_offset={:.3} close_gap={}",
            playhead_sec, ao, close_gap
        ));
        (ao, None)
    };

    // Pre-import snapshot for the mask rollback (only needed with real multi-range constraints).
    let mask_before: Option<Vec<f32>> =
        if selection_ranges.is_some() && !selection_window.is_empty() {
            Some(entry.pitch_edit.clone())
        } else {
            None
        };

    let target_slice = if let Some(clamp_len) = clamp_range_end {
        &mut entry.pitch_edit[..clamp_len]
    } else {
        &mut entry.pitch_edit[..]
    };

    // Clear the target range first so existing edits do not block the imported notes.
    midi_import::clear_pitch_edit_range_for_notes(
        &notes,
        frame_period_ms,
        target_slice,
        align_offset,
    );

    let touched =
        midi_import::write_notes_to_pitch_edit(&notes, frame_period_ms, target_slice, align_offset);

    // Fill the gaps between notes (only within the imported note range).
    if fill_gaps.unwrap_or(false) {
        // Use the imported notes' actual frame range so `fill_gaps_in_pitch_edit` does not
        // fill into earlier edited regions that already hold non-zero pitch.
        let mut min_frame = usize::MAX;
        let mut max_frame = 0usize;
        for note in &notes {
            let start_sec = note.start_sec + align_offset;
            let end_sec = note.end_sec + align_offset;
            if start_sec < 0.0 || !start_sec.is_finite() || !end_sec.is_finite() {
                continue;
            }
            let sf = ((start_sec * 1000.0) / frame_period_ms).round() as usize;
            let ef = ((end_sec * 1000.0) / frame_period_ms).round() as usize;
            if sf < entry.pitch_edit.len() {
                min_frame = min_frame.min(sf);
                max_frame = max_frame.max(ef.min(entry.pitch_edit.len()));
            }
        }
        if min_frame < max_frame && max_frame <= entry.pitch_edit.len() {
            let filled =
                midi_import::fill_gaps_in_pitch_edit(&mut entry.pitch_edit[min_frame..max_frame]);
            if filled > 0 {
                midi_log(format!("import_midi_to_pitch: fill_gaps filled={}", filled));
            }
        }
    }

    // Multi-range mask rollback: unselected gap frames get their pre-import value back
    // (matches the frontend's "do not merge gaps" semantics).
    if let Some(before) = mask_before {
        let mut reverted = 0usize;
        for idx in 0..entry.pitch_edit.len() {
            if selection_window.allows(idx) {
                continue;
            }
            if entry.pitch_edit[idx] != before[idx] {
                entry.pitch_edit[idx] = before[idx];
                reverted += 1;
            }
        }
        if reverted > 0 {
            midi_log(format!(
                "import_midi_to_pitch: multi-range mask reverted frames={}",
                reverted
            ));
        }
    }

    if touched > 0 {
        entry.pitch_edit_user_modified = true;
        midi_success(format!(
            "import_midi_to_pitch: success frames_touched={} notes_imported={}",
            touched,
            notes.len()
        ));
    } else {
        midi_log(format!(
            "import_midi_to_pitch: no_frames_touched notes={} pitch_edit_len={} frame_period_ms={:.3}",
            notes.len(), entry.pitch_edit.len(), frame_period_ms
        ));
        return serde_json::json!({"ok": false, "error": ErrorCode::NoFramesTouched.code()});
    }

    // Keep the post-import curve too: the authority path writes the diffed window.
    let after_curve = entry.pitch_edit.clone();
    // Decide both paths before releasing the lock. The authority path must NOT call
    // `write_authority_frames` while holding it (it re-takes the timeline lock: self-deadlock);
    // the legacy path needs the snapshot taken before release.
    let legacy_snapshot = if host.uses_param_authority() {
        None
    } else {
        tl.sync_clip_takes_from_flat();
        Some(tl.clone())
    };
    drop(tl);
    match legacy_snapshot {
        Some(snapshot) => host.publish_timeline(snapshot),
        // Plugin: write into the authority, not only the display array (Step 4A.4; see the
        // design notes). The standalone app and Capture have no authority: their timeline is
        // the authority, so they write the array and publish.
        None => {
            if let Some((start, values, present)) = pitch_write_window(&before_curve, &after_curve)
            {
                match host.write_authority_frames(
                    &root_track_id,
                    "pitch",
                    start,
                    &values,
                    Some(&present),
                    true,
                ) {
                    Some(Ok(_)) => {}
                    Some(Err(error)) => {
                        midi_log(format!(
                            "import_midi_to_pitch: authority_write_failed error={error}"
                        ));
                        return serde_json::json!({"ok": false, "error": error});
                    }
                    None => {
                        // Authority vanished midway (document destroyed): at least show the import.
                        let snapshot = host.timeline().lock_or_recover().clone();
                        host.publish_timeline(snapshot);
                    }
                }
            }
        }
    }

    if let Some(ref guid) = clipboard_guid {
        if !guid.is_empty() {
            take_clipboard_midi(host, guid);
        }
    }

    serde_json::json!({
        "ok": true,
        "notes_imported": notes.len(),
        "frames_touched": touched,
    })
}

/// The span that differs before/after the import: `(start frame, values, present bitmap)`.
/// `present` follows whether each value is an edit (see the design notes).
pub fn pitch_write_window(before: &[f32], after: &[f32]) -> Option<(u32, Vec<f32>, Vec<bool>)> {
    use crate::editor::param_authority::{default_value_for_key, is_edited_value, PITCH_EDIT};
    let len = before.len().min(after.len());
    let first = (0..len).find(|index| before[*index] != after[*index])?;
    let last = (0..len)
        .rev()
        .find(|index| before[*index] != after[*index])?;
    let values = after[first..=last].to_vec();
    let present = values
        .iter()
        .map(|value| is_edited_value(PITCH_EDIT, *value, default_value_for_key(PITCH_EDIT)))
        .collect();
    Some((first as u32, values, present))
}

#[cfg(test)]
mod tests;
