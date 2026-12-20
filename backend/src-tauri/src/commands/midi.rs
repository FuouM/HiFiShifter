// MIDI import commands (thin adapters over the kernel's `editor::midi_import`; the plugin
// runs the same implementation).
//
// - get_midi_tracks: parse a MIDI file and return the track list for the track picker
// - read_midi_clipboard_to_memory: read "Standard MIDI File" from the clipboard and cache it
// - import_midi_to_pitch: write the selected MIDI tracks' notes into pitch_edit
// - import_midi_as_clip / replace_midi_clip_data: create/edit notes-only clips (no audio)
//
// Only local MIDI clips stay app-side: the plugin timeline is a projection of the host
// manifest (`workspace_timeline_locked` keeps only clips with an assigned region).

use crate::state::AppState;
use hifishifter_kernel::midi_import;
use hifishifter_kernel::sync::MutexExt;

use super::param_selection_window::SelectionFrameRange;

// App-side adapter of the kernel MIDI import; the only difference is who owns the clipboard
// payload cache.
pub(crate) use hifishifter_kernel::editor::midi_import as shared;

impl shared::MidiImportHost for AppState {
    fn clipboard_midi(&self) -> &std::sync::Mutex<std::collections::VecDeque<(String, Vec<u8>)>> {
        &self.clipboard_midi_cache
    }
}

fn midi_log(message: impl AsRef<str>) {
    log::error!("[midi_import] {}", message.as_ref());
}

/// Translate the frontend's "what is this step" label into an undo-history entry type.
/// `HistoryOp` is a closed kernel enum, so this is a controlled mapping; unknown or missing
/// steps map to note editing (callers without `step` only edit notes).
fn history_op_for(
    step: Option<hifishifter_kernel::midi_edit::MidiEditStep>,
) -> crate::state::HistoryOp {
    use hifishifter_kernel::midi_edit::MidiEditStep;
    match step {
        Some(MidiEditStep::Velocity) => crate::state::HistoryOp::EditMidiVelocity,
        Some(MidiEditStep::Expression) => crate::state::HistoryOp::EditMidiExpression,
        Some(MidiEditStep::Transform) => crate::state::HistoryOp::EditMidiTransform,
        Some(MidiEditStep::Quantize) => crate::state::HistoryOp::EditMidiQuantize,
        Some(MidiEditStep::PitchSource) => crate::state::HistoryOp::EditMidiPitchSource,
        Some(MidiEditStep::Notes) | None => crate::state::HistoryOp::EditMidiNotes,
    }
}

fn error_payload(error: &str) -> hifishifter_kernel::models::TimelineStatePayload {
    hifishifter_kernel::models::TimelineStatePayload {
        ok: false,
        tracks: vec![],
        clips: vec![],
        created_clip_ids: None,
        created_track_ids: None,
        selected_track_id: None,
        selected_clip_id: None,
        bpm: 120.0,
        playhead_sec: 0.0,
        project_sec: None,
        project: None,
        missing_files: Some(vec![error.to_string()]),
        disabled_group_ids: vec![],
        tempo_map: None,
        undo_depth: None,
        redo_depth: None,
        notes_markdown: None,
        param_selection_restore: None,
        // Synthesized payload (error/placeholder): no version, so the frontend never
        // overwrites real state with it.
        revision: None,
        params_revision: None,
        scope_clip_ids: None,
    }
}

pub(super) fn get_midi_tracks(
    state: &AppState,
    midi_path: String,
    clipboard_guid: Option<String>,
) -> serde_json::Value {
    shared::get_midi_tracks(state, midi_path, clipboard_guid)
}

/// Read "Standard MIDI File" data from the system clipboard, cache it in memory and parse it.
///
/// Platform reading stays in `reaper_clipboard` (shared with the plugin through
/// `hifishifter-clipboard`); parsing, GUID and cache live in the shared kernel.
pub(super) fn read_midi_clipboard_to_memory(state: &AppState) -> serde_json::Value {
    shared::read_midi_clipboard_to_memory(
        state,
        crate::commands::reaper_clipboard::read_midi_clipboard(),
    )
}

/// Clipboard MIDI payload consumption and source resolution live in the shared kernel; this is
/// only a call alias for `import_midi_as_clip` / `replace_midi_clip_data`.
use shared::{resolve_midi_source, set_project_bpm_syncing_tempo_map, take_clipboard_midi};

/// Write the notes of the given MIDI tracks into the selected root track's pitch_edit.
/// Semantics (BPM fallback, selection alignment, multi-range mask rollback) are in the shared
/// kernel; this only packs Tauri's positional arguments into a request body.
pub(super) fn import_midi_to_pitch(
    state: &AppState,
    midi_path: String,
    track_indices: Vec<usize>,
    selection_ranges: Option<Vec<SelectionFrameRange>>,
    fill_gaps: Option<bool>,
    note_bpm_mode: Option<String>,
    specified_bpm: Option<f64>,
    import_midi_bpm_as_project: Option<bool>,
    clipboard_guid: Option<String>,
    close_leading_gap: Option<bool>,
) -> serde_json::Value {
    shared::import_midi_to_pitch(
        state,
        shared::ImportMidiToPitchRequest {
            midi_path,
            track_indices,
            selection_ranges,
            fill_gaps,
            note_bpm_mode,
            specified_bpm,
            import_midi_bpm_as_project,
            clipboard_guid,
            close_leading_gap,
        },
    )
}

/// Split a MIDI clip into several clips by the **tracks of the original file**.
///
/// The file is re-read with the same parser (via `MidiTakeData::source_path` kept on the take)
/// because merged notes carry no track origin, and the split must rebuild track names,
/// tempo/time signature and role too. The first part stays on the original track, the rest each
/// get a new track (same as importing multi-track files unmerged).
pub(super) fn split_midi_clip_tracks(
    state: &AppState,
    clip_id: String,
    track_indices: Vec<usize>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    let (source_path, start_sec, track_id, clip_name, pitch_source, project_bpm) = {
        let tl = state.timeline.lock_or_recover();
        let Some(clip) = tl.clips.iter().find(|clip| clip.id == clip_id) else {
            return error_payload("clip_not_found");
        };
        let Some(take) = clip.midi_take.as_ref() else {
            return error_payload("not_midi_item");
        };
        if take.source_path.trim().is_empty() {
            return error_payload("midi_split_source_missing");
        }
        (
            take.source_path.clone(),
            clip.start_sec,
            clip.track_id.clone(),
            clip.name.clone(),
            take.pitch_source,
            tl.bpm,
        )
    };

    let (parse_result, _) =
        match resolve_midi_source(state, Some(&source_path), None, Some(project_bpm)) {
            Ok(value) => value,
            Err(error) => return error_payload(&error),
        };
    let indices: Vec<usize> = if track_indices.is_empty() {
        (0..parse_result.track_data.len()).collect()
    } else {
        track_indices
            .iter()
            .copied()
            .filter(|index| *index < parse_result.track_data.len())
            .collect()
    };
    if indices.is_empty() {
        return error_payload("no_notes_in_track");
    }

    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportMidi);

    let mut created_clip_ids: Vec<String> = Vec::new();
    let mut current_track_id = Some(track_id);
    for (position, &index) in indices.iter().enumerate() {
        let mut data = parse_result.track_data[index].clone();
        if data.notes.is_empty() {
            continue;
        }
        // Split by track: new clips inherit the source take's source state (switch + rules).
        data.pitch_source = pitch_source;
        data.preview.enabled = !pitch_source.enabled;
        let track_label = if data.name.trim().is_empty() {
            clip_name.clone()
        } else {
            format!("{} - {}", clip_name, data.name)
        };
        if position > 0 {
            current_track_id = Some(tl.add_track(Some(track_label.clone()), None, None));
        }
        let length = data.effective_length_sec().max(0.1);
        let new_clip_id = tl.add_clip(
            current_track_id.clone(),
            Some(track_label),
            Some(start_sec),
            Some(length),
            None,
        );
        if let Some(clip) = tl.clips.iter_mut().find(|clip| clip.id == new_clip_id) {
            clip.pitch_range = Some(hifishifter_kernel::models::PitchRange {
                min: data.notes.iter().fold(127.0f32, |m, note| m.min(note.note)),
                max: data.notes.iter().fold(0.0f32, |m, note| m.max(note.note)),
            });
            clip.color = if pitch_source.enabled {
                "cyan".to_string()
            } else {
                "blue".to_string()
            };
            clip.source_path = None;
            clip.source_path_relative = None;
            clip.set_midi_take(data);
        }
        created_clip_ids.push(new_clip_id);
    }

    if created_clip_ids.is_empty() {
        return error_payload("no_notes_in_track");
    }
    // Split = replace 1 clip with N. Remove by id so a freshly created clip is never removed
    // by position.
    tl.clips.retain(|clip| clip.id != clip_id);
    if tl.selected_clip_id.as_deref() == Some(clip_id.as_str()) {
        tl.selected_clip_id = created_clip_ids.first().cloned();
    }
    tl.sync_clip_takes_from_flat();
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.created_clip_ids = Some(created_clip_ids);
    payload.project = Some(state.project_meta_payload());
    payload
}

/// Import a MIDI file as a MIDI clip on the timeline (no audio source).
///
/// The clip has `source_path = None` and `midi_note_data` holding the extracted note events;
/// its length is the end time of the last note. Returns the full timeline state payload so the
/// frontend can update its Redux store.
pub(super) fn import_midi_as_clip(
    state: &AppState,
    midi_path: String,
    track_indices: Vec<usize>,
    track_id: Option<String>,
    start_sec: f64,
    fill_gaps: Option<bool>,
    multi_track_merge: Option<bool>,
    note_bpm_mode: Option<String>,
    specified_bpm: Option<f64>,
    import_midi_bpm_as_project: Option<bool>,
    clipboard_guid: Option<String>,
    close_leading_gap: Option<bool>,
    import_midi_as_tempo_map: Option<bool>,
    import_midi_tempo: Option<bool>,
    import_midi_time_signature: Option<bool>,
    import_midi_key_signature: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    midi_log(format!(
        "import_midi_as_clip: path={} clipboard_guid={:?} track_indices={:?} track_id={:?} start_sec={:.3} fill_gaps={:?} multi_track_merge={:?} note_bpm_mode={:?} specified_bpm={:?} import_midi_bpm_as_project={:?} close_leading_gap={:?} import_as_tempo_map={:?} import_tempo={:?} import_ts={:?} import_key={:?}",
        midi_path, clipboard_guid, track_indices, track_id, start_sec, fill_gaps, multi_track_merge, note_bpm_mode, specified_bpm, import_midi_bpm_as_project, close_leading_gap, import_midi_as_tempo_map, import_midi_tempo, import_midi_time_signature, import_midi_key_signature
    ));

    // Lock briefly to read bpm / time signature; parse the MIDI file outside the lock (sync
    // command on the main thread: parsing under the lock would freeze all other commands).
    let (project_bpm, project_beats_per_bar, project_time_signature_denominator) = {
        let tl = state.timeline.lock_or_recover();
        let bpm = tl.bpm;
        let p = state.project.lock_or_recover();
        (bpm, p.beats_per_bar, p.time_signature_denominator)
    };

    let (mut parse_result, source_stem) = match resolve_midi_source(
        state,
        Some(&midi_path).filter(|s| !s.is_empty()),
        clipboard_guid.as_deref(),
        Some(project_bpm),
    ) {
        Ok((r, stem)) => (r, stem),
        Err(e) => {
            midi_log(format!("import_midi_as_clip: parse_error={}", e));
            return error_payload(&e);
        }
    };

    let mut tl = state.timeline.lock_or_recover();

    let file_stem = source_stem.unwrap_or_else(|| "MIDI".to_string());

    let initial_bpm = parse_result.initial_bpm;

    // ── BPM import and remapping ──
    let import_as_project = import_midi_bpm_as_project.unwrap_or(false);
    if import_as_project {
        set_project_bpm_syncing_tempo_map(&mut tl, initial_bpm);
        midi_log(format!(
            "import_midi_as_clip: set_project_bpm from {project_bpm} to {initial_bpm}"
        ));
    }

    let mode = note_bpm_mode.as_deref().unwrap_or("midi");
    let target_bpm: Option<f64> = match mode {
        "project" => {
            if import_as_project {
                None // project BPM already set to the MIDI BPM: treated as the MIDI's own BPM
            } else {
                Some(project_bpm)
            }
        }
        "specified" => specified_bpm.filter(|&b| b > 0.0 && b.is_finite()),
        _ => None, // "midi" mode: no remapping
    };

    if let Some(tbpm) = target_bpm {
        let scale = initial_bpm / tbpm;
        midi_log(format!(
            "import_midi_as_clip: bpm_remap initial_bpm={initial_bpm:.2} target_bpm={tbpm:.2} scale={scale:.6}"
        ));
        for track_notes in &mut parse_result.track_notes {
            for note in track_notes {
                note.start_sec *= scale;
                note.end_sec *= scale;
            }
        }
    }

    // ── Import as tempo map (replaces the project's current tempo map) ──
    if import_midi_as_tempo_map.unwrap_or(false) {
        let points = midi_import::build_tempo_map_points_from_midi(
            &parse_result,
            import_midi_tempo.unwrap_or(true),
            import_midi_time_signature.unwrap_or(true),
            import_midi_key_signature.unwrap_or(false),
            tl.bpm,
            project_beats_per_bar,
            // Pass the project time-signature denominator through: with no MIDI time-signature
            // event fall back to the project base (else 6/8 would be silently reset to 6/4).
            project_time_signature_denominator,
        );
        let render_scale_signature_before = tl.render_scale_signature();

        // Check whether anything changes before taking an undo snapshot (idempotent like
        // set_timeline_tempo_map: no change, no undo step).
        let will_change = match &points {
            Some(pts) => {
                let has_change = pts.iter().any(|p| p.position_sec > 1e-9) || pts.len() > 1;
                if has_change {
                    true
                } else {
                    // No changes after position 0: do the project base values (BPM/time
                    // signature) differ from the current state?
                    pts.first()
                        .map(|first| {
                            (tl.bpm - first.bpm.clamp(10.0, 960.0)).abs() > 1e-9
                                || project_beats_per_bar
                                    != first.numerator.unwrap_or(4).clamp(1, 32)
                                || project_time_signature_denominator
                                    != first.denominator.unwrap_or(4)
                        })
                        .unwrap_or(false)
                }
            }
            None => tl.tempo_map.is_some(),
        };
        if will_change {
            state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportMidi);
        }

        // The no-change branch may change the project scale by applying the position-0 key
        // signature; render_scale_signature covers it, so project_scale_changed is not tracked.
        match points {
            Some(points) => {
                let has_change = points.iter().any(|p| p.position_sec > 1e-9) || points.len() > 1;
                if has_change {
                    tl.tempo_map = Some(points);
                    tl.normalize_tempo_map();
                    // The initial point is the project base record: an empty scale is
                    // materialized as the project scale.
                    {
                        let p = state.project.lock_or_recover();
                        if let Some(first_points) = tl.tempo_map.as_mut() {
                            if let Some(first) = first_points.first_mut() {
                                if first.scale.is_none() {
                                    first.scale =
                                        Some(crate::state::tempo_scale_data_from_project(&p));
                                }
                            }
                        }
                    }
                    // Sync project base BPM / time signature / scale (including the imported
                    // key signature; same two-way sync contract as set_timeline_tempo_map).
                    {
                        let mut p = state.project.lock_or_recover();
                        state.sync_project_record_from_tempo_map(&mut tl, &mut p);
                    }
                    midi_log(format!(
                        "import_midi_as_clip: tempo_map imported with {} points",
                        tl.tempo_map.as_ref().map(|p| p.len()).unwrap_or(0)
                    ));
                } else {
                    // No changes after 0: only apply the position-0 point to the project base
                    // (tempo/time signature/scale).
                    if let Some(first) = points.first() {
                        tl.bpm = first.bpm.clamp(10.0, 960.0);
                        if let Ok(mut p) = state.project.lock() {
                            p.beats_per_bar = first.numerator.unwrap_or(4).clamp(1, 32);
                            p.time_signature_denominator = first.denominator.unwrap_or(4);
                            if let Some(scale) = first.scale.as_ref() {
                                if let Some(key) = scale.key.as_deref() {
                                    let key = key.to_string();
                                    if p.base_scale != key || p.use_custom_scale {
                                        // The base-scale change is already captured by
                                        // render_scale_signature.
                                    }
                                    tl.project_scale_notes =
                                        crate::state::scale_notes_for_key(&key)
                                            .unwrap_or_else(|| vec![0, 2, 4, 5, 7, 9, 11]);
                                    p.base_scale = key;
                                    p.use_custom_scale = false;
                                    p.custom_scale = None;
                                    p.dirty = true;
                                }
                            }
                            p.dirty = true;
                        }
                        // This branch skips checkpoint_timeline (no undo step) but BPM/time
                        // signature/scale are written: saving uses timeline_version to detect
                        // changes since the snapshot, so not bumping it here would let a save in
                        // that window clear dirty wrongly.
                        state.bump_timeline_version();
                    }
                    tl.tempo_map = None;
                    midi_log("import_midi_as_clip: no tempo map change (initial values applied to project)");
                }
            }
            None => {
                tl.tempo_map = None;
                midi_log("import_midi_as_clip: no tempo map events found; cleared");
            }
        }
        let render_scale_signature_after = tl.render_scale_signature();
        if render_scale_signature_before != render_scale_signature_after {
            for clip in &tl.clips {
                hifishifter_kernel::synth_clip_cache::invalidate_clip_all_caches(&clip.id);
            }
            if let Some(handle) = state.app_handle.get() {
                crate::commands::playback::request_background_render(handle);
            }
        }
    }

    let fill = fill_gaps.unwrap_or(false);
    let multi = multi_track_merge.unwrap_or(true);
    let close_gap = close_leading_gap.unwrap_or(true);

    if multi {
        // ── Merge mode: merge the notes of all selected tracks into one clip ──
        let notes: Vec<midi_import::MidiNoteEvent> = {
            let mut all: Vec<_> = if track_indices.is_empty() {
                parse_result.track_notes.into_iter().flatten().collect()
            } else {
                track_indices
                    .iter()
                    .filter_map(|&idx| parse_result.track_notes.get(idx))
                    .flatten()
                    .cloned()
                    .collect()
            };
            all.sort_by(|a, b| {
                a.start_sec
                    .partial_cmp(&b.start_sec)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            all
        };

        if notes.is_empty() {
            midi_log("import_midi_as_clip: no_notes");
            return error_payload("no_notes_in_track");
        }

        let last_end = notes.iter().map(|n| n.end_sec).fold(0.0f64, f64::max);

        let first_start = notes
            .iter()
            .map(|n| n.start_sec)
            .fold(f64::INFINITY, f64::min);
        let length_sec = if close_gap {
            (last_end - first_start).max(0.1)
        } else {
            last_end.max(0.1)
        };
        let normalized_notes: Vec<midi_import::MidiNoteEvent> = notes
            .into_iter()
            .map(|n| midi_import::MidiNoteEvent {
                start_sec: if close_gap {
                    n.start_sec - first_start
                } else {
                    n.start_sec
                },
                end_sec: if close_gap {
                    n.end_sec - first_start
                } else {
                    n.end_sec
                },
                note: n.note,
                velocity: n.velocity,
                channel: n.channel,
                muted: false,
                release_velocity: 0,
            })
            .collect();

        let pitch_range = {
            let min_note = normalized_notes.iter().fold(127.0f32, |m, n| m.min(n.note));
            let max_note = normalized_notes.iter().fold(0.0f32, |m, n| m.max(n.note));
            Some(hifishifter_kernel::models::PitchRange {
                min: min_note,
                max: max_note,
            })
        };

        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportMidi);

        let clip_id = tl.add_clip(
            track_id,
            Some(file_stem),
            Some(start_sec),
            Some(length_sec),
            None,
        );

        if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == clip_id) {
            clip.set_pitch_reference_notes(normalized_notes, fill);
            clip.pitch_range = pitch_range;
            clip.color = "cyan".to_string();
            clip.source_path = None;
            clip.source_path_relative = None;
        }

        midi_log(format!(
            "import_midi_as_clip: created clip_id={} length_sec={:.3} notes={}",
            clip_id,
            length_sec,
            tl.clips
                .iter()
                .find(|c| c.id == clip_id)
                .and_then(|c| c.midi_note_data.as_ref())
                .map(|n| n.len())
                .unwrap_or(0)
        ));

        let root_track_id = tl.resolve_root_track_id(
            &tl.clips
                .iter()
                .find(|c| c.id == clip_id)
                .map(|c| c.track_id.clone())
                .unwrap_or_default(),
        );
        tl.sync_clip_takes_from_flat();
        state.audio_engine.update_timeline(tl.clone());
        let mut payload = state.timeline_payload(&tl);
        payload.created_clip_ids = Some(vec![clip_id]);
        payload.project = Some(state.project_meta_payload());
        drop(tl);
        if let Some(root) = root_track_id {
            hifishifter_kernel::pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
        }
        payload
    } else {
        // ── Non-merge mode: each track separately, overlapping notes to different clips ──
        let resolved_indices: Vec<usize> = if track_indices.is_empty() {
            (0..parse_result.track_notes.len()).collect()
        } else {
            track_indices
                .iter()
                .filter(|&&idx| idx < parse_result.track_notes.len())
                .copied()
                .collect()
        };

        if resolved_indices.is_empty() {
            midi_log("import_midi_as_clip: no_tracks");
            return error_payload("no_notes_in_track");
        }

        state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportMidi);

        let mut created_clip_ids: Vec<String> = vec![];
        let mut created_track_ids: Vec<String> = vec![];
        let mut current_track_id = track_id;

        for (ti, &track_idx) in resolved_indices.iter().enumerate() {
            let track_notes = &parse_result.track_notes[track_idx];
            if track_notes.is_empty() {
                continue;
            }

            let track_info = &parse_result.tracks[track_idx];
            let track_name = if track_info.name.is_empty() {
                format!("Track {}", track_idx + 1)
            } else {
                track_info.name.clone()
            };

            let groups = midi_import::split_notes_into_non_overlapping_groups(track_notes);

            for (gi, group) in groups.iter().enumerate() {
                if group.is_empty() {
                    continue;
                }

                if current_track_id.is_none() {
                    let new_id = tl.add_track(Some(file_stem.clone()), None, None);
                    created_track_ids.push(new_id.clone());
                    current_track_id = Some(new_id);
                }

                let first_start = group
                    .iter()
                    .map(|n| n.start_sec)
                    .fold(f64::INFINITY, f64::min);
                let last_end = group.iter().map(|n| n.end_sec).fold(0.0f64, f64::max);
                let normalized: Vec<midi_import::MidiNoteEvent> = group
                    .iter()
                    .map(|n| midi_import::MidiNoteEvent {
                        start_sec: if close_gap {
                            n.start_sec - first_start
                        } else {
                            n.start_sec
                        },
                        end_sec: if close_gap {
                            n.end_sec - first_start
                        } else {
                            n.end_sec
                        },
                        note: n.note,
                        velocity: n.velocity,
                        channel: n.channel,
                        muted: false,
                        release_velocity: 0,
                    })
                    .collect();

                let pitch_range = {
                    let min_note = normalized.iter().fold(127.0f32, |m, n| m.min(n.note));
                    let max_note = normalized.iter().fold(0.0f32, |m, n| m.max(n.note));
                    Some(hifishifter_kernel::models::PitchRange {
                        min: min_note,
                        max: max_note,
                    })
                };

                let clip_name = if groups.len() > 1 {
                    format!("{} - {} #{}", file_stem, track_name, gi + 1)
                } else {
                    format!("{} - {}", file_stem, track_name)
                };

                let clip_id = tl.add_clip(
                    current_track_id.clone(),
                    Some(clip_name),
                    Some(start_sec),
                    Some(if close_gap {
                        (last_end - first_start).max(0.1)
                    } else {
                        last_end.max(0.1)
                    }),
                    None,
                );

                if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == clip_id) {
                    clip.set_pitch_reference_notes(normalized, fill);
                    clip.pitch_range = pitch_range;
                    clip.color = "cyan".to_string();
                    clip.source_path = None;
                    clip.source_path_relative = None;
                }

                created_clip_ids.push(clip_id);

                if gi + 1 < groups.len() {
                    let insert_pos = current_track_id
                        .as_ref()
                        .and_then(|tid| tl.tracks.iter().position(|t| t.id == *tid))
                        .map(|pos| pos + 1);
                    let new_name = if groups.len() > 1 {
                        format!("{} - {} #{}", file_stem, track_name, gi + 2)
                    } else {
                        format!("{} - {}", file_stem, track_name)
                    };
                    let new_id = tl.add_track(Some(new_name), None, insert_pos);
                    created_track_ids.push(new_id.clone());
                    current_track_id = Some(new_id);
                }
            }

            if ti + 1 < resolved_indices.len() {
                let insert_pos = current_track_id
                    .as_ref()
                    .and_then(|tid| tl.tracks.iter().position(|t| t.id == *tid))
                    .map(|pos| pos + 1);
                let new_id = tl.add_track(Some(file_stem.clone()), None, insert_pos);
                created_track_ids.push(new_id.clone());
                current_track_id = Some(new_id);
            }
        }

        midi_log(format!(
            "import_midi_as_clip: multi_track_merge=false created_clips={} created_tracks={}",
            created_clip_ids.len(),
            created_track_ids.len()
        ));

        // Auto-group all created pitch reference clips when multi_track_merge is disabled
        if created_clip_ids.len() >= 2 {
            tl.group_clips(&created_clip_ids);
        }

        let mut root_track_ids: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for clip_id in &created_clip_ids {
            if let Some(clip) = tl.clips.iter().find(|c| c.id == *clip_id) {
                if let Some(root) = tl.resolve_root_track_id(&clip.track_id) {
                    root_track_ids.insert(root);
                }
            }
        }
        tl.sync_clip_takes_from_flat();
        state.audio_engine.update_timeline(tl.clone());
        let mut payload = state.timeline_payload(&tl);
        payload.created_clip_ids = Some(created_clip_ids);
        payload.created_track_ids = Some(created_track_ids);
        payload.project = Some(state.project_meta_payload());
        drop(tl);
        for root in &root_track_ids {
            hifishifter_kernel::pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, root);
        }

        if let Some(ref guid) = clipboard_guid {
            if !guid.is_empty() {
                take_clipboard_midi(state, guid);
            }
        }

        payload
    }
}

/// Import MIDI as real take-level MIDI content (MIDI take or pitch-reference role).
///
/// Separate from the old import_midi_as_clip, which flattened notes into a single pitch
/// reference line; this path keeps polyphony/channels/velocity/bends/CC in ClipTake.midi_take.
pub(super) fn import_midi_as_take(
    state: &AppState,
    midi_path: String,
    track_indices: Vec<usize>,
    track_id: Option<String>,
    start_sec: f64,
    multi_track_merge: Option<bool>,
    note_bpm_mode: Option<String>,
    specified_bpm: Option<f64>,
    import_midi_bpm_as_project: Option<bool>,
    clipboard_guid: Option<String>,
    close_leading_gap: Option<bool>,
    midi_pitch_source: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    let project_bpm = {
        let tl = state.timeline.lock_or_recover();
        tl.bpm
    };
    let (mut parse_result, source_stem) = match resolve_midi_source(
        state,
        Some(&midi_path).filter(|s| !s.is_empty()),
        clipboard_guid.as_deref(),
        Some(project_bpm),
    ) {
        Ok(value) => value,
        Err(error) => return error_payload(&error),
    };
    let initial_bpm = parse_result.initial_bpm;
    let mut tl = state.timeline.lock_or_recover();
    let import_as_project = import_midi_bpm_as_project.unwrap_or(false);
    if import_as_project {
        set_project_bpm_syncing_tempo_map(&mut tl, initial_bpm);
    }
    let target_bpm = match note_bpm_mode.as_deref().unwrap_or("midi") {
        "project" if !import_as_project => Some(project_bpm),
        "specified" => specified_bpm.filter(|b| b.is_finite() && *b > 0.0),
        _ => None,
    };
    if let Some(target) = target_bpm {
        let scale = initial_bpm / target;
        if scale.is_finite() && scale > 0.0 {
            for data in &mut parse_result.track_data {
                data.scale_time(scale);
            }
        }
    }
    // Record the source file: after a multi-track merge, "split by track" can only re-read the
    // original file. Clipboard sources have no path and stay empty (no split entry then).
    let source_path = if !midi_path.is_empty() && clipboard_guid.is_none() {
        midi_path.clone()
    } else {
        String::new()
    };
    for data in &mut parse_result.track_data {
        data.source_path = source_path.clone();
    }

    // Default to "as pitch source": the most common use of REAPER / external .mid files is a
    // vocal reference line. Unsetting the source in the clip menu keeps the notes.
    let pitch_source = midi_pitch_source
        .unwrap_or(true)
        .then(hifishifter_kernel::midi_take::PitchSourceOptions::default);
    let close_gap = close_leading_gap.unwrap_or(pitch_source.is_some());
    let merge = multi_track_merge.unwrap_or(true);
    let indices: Vec<usize> = if track_indices.is_empty() {
        (0..parse_result.track_data.len()).collect()
    } else {
        track_indices
            .iter()
            .copied()
            .filter(|index| *index < parse_result.track_data.len())
            .collect()
    };
    if indices.is_empty() {
        return error_payload("no_notes_in_track");
    }
    let file_stem = source_stem.unwrap_or_else(|| "MIDI".to_string());
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportMidi);

    let mut created_clip_ids = Vec::new();
    let mut created_track_ids = Vec::new();
    let mut current_track_id = track_id;
    if merge {
        let mut merged = hifishifter_kernel::midi_take::MidiTakeData::default();
        for &index in &indices {
            let data = parse_result.track_data[index].clone();
            if data.notes.is_empty() {
                continue;
            }
            merged.merge_from(&data, 0.0);
        }
        if merged.notes.is_empty() {
            return error_payload("no_notes_in_track");
        }
        if close_gap {
            merged.trim_leading_silence();
        }
        merged.pitch_source = pitch_source.map_or_else(
            Default::default,
            hifishifter_kernel::midi_take::PitchSourceState::enabled_with,
        );
        merged.source_path = source_path.clone();
        merged.preview.enabled = pitch_source.is_none();
        let length = merged.effective_length_sec().max(0.1);
        let clip_id = tl.add_clip(
            current_track_id.clone(),
            Some(file_stem.clone()),
            Some(start_sec),
            Some(length),
            None,
        );
        if let Some(clip) = tl.clips.iter_mut().find(|clip| clip.id == clip_id) {
            clip.set_midi_take(merged.clone());
            clip.pitch_range = Some(hifishifter_kernel::models::PitchRange {
                min: merged.notes.iter().fold(127.0f32, |m, n| m.min(n.note)),
                max: merged.notes.iter().fold(0.0f32, |m, n| m.max(n.note)),
            });
            clip.color = if pitch_source.is_some() {
                "cyan".to_string()
            } else {
                "blue".to_string()
            };
            clip.source_path = None;
            clip.source_path_relative = None;
        }
        created_clip_ids.push(clip_id);
    } else {
        for (position, &index) in indices.iter().enumerate() {
            let mut data = parse_result.track_data[index].clone();
            data.pitch_source = pitch_source.map_or_else(
                Default::default,
                hifishifter_kernel::midi_take::PitchSourceState::enabled_with,
            );
            data.preview.enabled = pitch_source.is_none();
            if data.notes.is_empty() {
                continue;
            }
            if close_gap {
                data.trim_leading_silence();
            }
            if position > 0 {
                current_track_id = Some(tl.add_track(Some(file_stem.clone()), None, None));
                if let Some(id) = current_track_id.clone() {
                    created_track_ids.push(id);
                }
            }
            let length = data.effective_length_sec().max(0.1);
            let name = if data.name.trim().is_empty() {
                file_stem.clone()
            } else {
                format!("{} - {}", file_stem, data.name)
            };
            let clip_id = tl.add_clip(
                current_track_id.clone(),
                Some(name),
                Some(start_sec),
                Some(length),
                None,
            );
            if let Some(clip) = tl.clips.iter_mut().find(|clip| clip.id == clip_id) {
                clip.set_midi_take(data.clone());
                clip.pitch_range = Some(hifishifter_kernel::models::PitchRange {
                    min: data.notes.iter().fold(127.0f32, |m, n| m.min(n.note)),
                    max: data.notes.iter().fold(0.0f32, |m, n| m.max(n.note)),
                });
                clip.color = if pitch_source.is_some() {
                    "cyan".to_string()
                } else {
                    "blue".to_string()
                };
                clip.source_path = None;
                clip.source_path_relative = None;
            }
            created_clip_ids.push(clip_id);
        }
    }
    if created_clip_ids.is_empty() {
        return error_payload("no_notes_in_track");
    }
    tl.sync_clip_takes_from_flat();
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.created_clip_ids = Some(created_clip_ids);
    payload.created_track_ids = Some(created_track_ids);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if let Some(ref guid) = clipboard_guid {
        if !guid.is_empty() {
            take_clipboard_midi(state, guid);
        }
    }
    payload
}

pub(super) fn get_midi_take(
    state: &AppState,
    clip_id: String,
    take_id: Option<String>,
) -> serde_json::Value {
    let tl = state.timeline.lock_or_recover();
    match tl.midi_take_snapshot(&clip_id, take_id.as_deref()) {
        Ok(snapshot) => serde_json::json!({"ok": true, "snapshot": snapshot}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    }
}

/// Commit one MIDI edit (one gesture = one history entry).
///
/// Runs the pure-function patch first without touching state: a failure (hash conflict /
/// index out of range) leaves no empty undo step. Checkpoint and write-back happen only after.
pub(super) fn edit_midi_take(
    state: &AppState,
    clip_id: String,
    take_id: Option<String>,
    patch: serde_json::Value,
) -> serde_json::Value {
    // Failures return a snapshot too: the frontend decides by "does the reply carry a
    // snapshot" (with one, content changed elsewhere and the edit can be rebased; without one
    // nothing is known), so every failure path must include it or failures get dropped silently.
    let patch: hifishifter_kernel::midi_edit::MidiEditPatch = match serde_json::from_value(patch) {
        Ok(patch) => patch,
        Err(error) => {
            let snapshot = {
                let tl = state.timeline.lock_or_recover();
                tl.midi_take_snapshot(&clip_id, take_id.as_deref()).ok()
            };
            return serde_json::json!({
                "ok": false,
                "error": format!("invalid_patch: {error}"),
                "snapshot": snapshot,
            });
        }
    };
    let mut tl = state.timeline.lock_or_recover();
    let snapshot = match tl.midi_take_snapshot(&clip_id, take_id.as_deref()) {
        Ok(snapshot) => snapshot,
        // Even the snapshot is unreadable: the frontend reports the error code.
        Err(error) => return serde_json::json!({"ok": false, "error": error}),
    };
    if let Err(error) = hifishifter_kernel::midi_edit::apply_patch(&snapshot.data, &patch) {
        return serde_json::json!({"ok": false, "error": error, "snapshot": snapshot});
    }
    state.checkpoint_timeline(&tl, history_op_for(patch.step));
    let data = match tl.edit_midi_take(&clip_id, take_id.as_deref(), patch) {
        Ok(data) => data,
        Err(error) => return serde_json::json!({"ok": false, "error": error, "snapshot": snapshot}),
    };
    tl.sync_clip_takes_from_flat();
    state.audio_engine.update_timeline(tl.clone());
    // Final state of a commit = read back: `edit_midi_take`'s `data` is the normalized content
    // after writing; re-read the snapshot and hand `contentHash` and `expressionRoundTrip` to
    // the frontend, so what was written and the next CAS base cannot disagree.
    let snapshot = match tl.midi_take_snapshot(&clip_id, take_id.as_deref()) {
        Ok(snapshot) => snapshot,
        Err(error) => return serde_json::json!({"ok": false, "error": error}),
    };
    // The payload describes only the written clip: a full timeline (a 50k-note take is 4-6 MB)
    // would be deserialized on the WebView main thread for every note edit. The scoped payload
    // (`to_payload_scoped`) carries only `clip_id`; the frontend merges by id (see the
    // `scope_clip_ids` branch of `helpersTimeline`).
    let mut payload = state.timeline_payload_scoped(&tl, std::slice::from_ref(&clip_id));
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    serde_json::json!({
        "ok": true,
        "data": data,
        "contentHash": snapshot.content_hash.clone(),
        "expressionRoundTrip": snapshot.expression_round_trip,
        "snapshot": snapshot,
        "payload": payload,
    })
}

/// Create a MIDI clip (empty content is still a MIDI take; the length does not become 0).
///
/// The reply carries `snapshot`, `takeId` and a **scoped** payload so the frontend gets the
/// binding, content and timeline change in one call. Details:
/// docs/backend/src-tauri/commands/midi.md
pub(super) fn create_midi_clip(
    state: &AppState,
    track_id: Option<String>,
    start_sec: f64,
    length_sec: f64,
    name: String,
    pitch_source: Option<bool>,
    init: Option<crate::state::MidiTakeInit>,
) -> serde_json::Value {
    let pitch_source = pitch_source
        .unwrap_or(false)
        .then(hifishifter_kernel::midi_take::PitchSourceOptions::default);
    let mut tl = state.timeline.lock_or_recover();
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::AddClip);
    let clip_id =
        match tl.create_midi_clip(track_id, start_sec, length_sec, name, pitch_source, init) {
            Ok(clip_id) => clip_id,
            Err(error) => return serde_json::json!({"ok": false, "error": error}),
        };
    tl.sync_clip_takes_from_flat();
    state.audio_engine.update_timeline(tl.clone());
    // Read the snapshot before `drop(tl)`: it is the sole authority on what the take is now and
    // the frontend's CAS base for the next write. Unreadable means failure (a clip without
    // editable content is harder to debug than a clear error).
    let snapshot = match tl.midi_take_snapshot(&clip_id, None) {
        Ok(snapshot) => snapshot,
        Err(error) => return serde_json::json!({"ok": false, "error": error}),
    };
    let take_id = snapshot.take_id.clone();
    let mut payload = state.timeline_payload_scoped(&tl, std::slice::from_ref(&clip_id));
    payload.created_clip_ids = Some(vec![clip_id.clone()]);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    serde_json::json!({
        "ok": true,
        "clipId": clip_id,
        "takeId": take_id,
        "snapshot": snapshot,
        "payload": payload,
    })
}

/// Replace an existing MIDI take with a new MIDI file, keeping role/audition/name.
///
/// Unlike replace_midi_clip_data (legacy pitch-reference mirror, forces PitchReference), this
/// writes midi_take and keeps the target take's role and audition settings.
pub(super) fn replace_midi_take(
    state: &AppState,
    clip_id: String,
    midi_path: String,
    track_indices: Vec<usize>,
    note_bpm_mode: Option<String>,
    specified_bpm: Option<f64>,
    import_midi_bpm_as_project: Option<bool>,
    clipboard_guid: Option<String>,
    close_leading_gap: Option<bool>,
    multi_track_merge: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    let project_bpm = {
        let tl = state.timeline.lock_or_recover();
        tl.bpm
    };
    let (mut parse_result, _stem) = match resolve_midi_source(
        state,
        Some(&midi_path).filter(|path| !path.is_empty()),
        clipboard_guid.as_deref(),
        Some(project_bpm),
    ) {
        Ok(value) => value,
        Err(error) => return error_payload(&error),
    };
    let initial_bpm = parse_result.initial_bpm;
    let mut tl = state.timeline.lock_or_recover();
    let import_as_project = import_midi_bpm_as_project.unwrap_or(false);
    if import_as_project {
        set_project_bpm_syncing_tempo_map(&mut tl, initial_bpm);
    }
    let target_bpm = match note_bpm_mode.as_deref().unwrap_or("midi") {
        "project" if !import_as_project => Some(project_bpm),
        "specified" => specified_bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0),
        _ => None,
    };
    if let Some(target) = target_bpm {
        let scale = initial_bpm / target;
        if scale.is_finite() && scale > 0.0 {
            for data in &mut parse_result.track_data {
                data.scale_time(scale);
            }
        }
    }
    let indices: Vec<usize> = if track_indices.is_empty() {
        (0..parse_result.track_data.len()).collect()
    } else {
        track_indices
            .iter()
            .copied()
            .filter(|index| *index < parse_result.track_data.len())
            .collect()
    };
    if indices.is_empty() {
        return error_payload("no_notes_in_track");
    }
    let merge = multi_track_merge.unwrap_or(true);
    let mut merged = hifishifter_kernel::midi_take::MidiTakeData::default();
    for &index in &indices {
        if merge {
            merged.merge_from(&parse_result.track_data[index], 0.0);
        } else if merged.notes.is_empty() {
            merged = parse_result.track_data[index].clone();
        }
    }
    if merged.notes.is_empty() && merged.length_sec <= 0.0 {
        return error_payload("no_notes_in_track");
    }
    if close_leading_gap.unwrap_or(false) {
        merged.trim_leading_silence();
    }
    let existing = tl
        .clips
        .iter()
        .find(|clip| clip.id == clip_id)
        .and_then(|clip| clip.active_take().midi_take.clone());
    let Some(existing) = existing else {
        return error_payload("not_a_midi_take");
    };
    merged.pitch_source = existing.pitch_source;
    merged.preview = existing.preview;
    if merged.name.trim().is_empty() {
        merged.name = existing.name.clone();
    }
    let length = merged.effective_length_sec().max(0.1);
    // The semantics is "import notes from a file", not "edit": the undo list shows "Import MIDI".
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportMidi);
    if let Some(clip) = tl.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.set_midi_take(merged.clone());
        clip.length_sec = length;
        clip.source_start_sec = 0.0;
        clip.source_end_sec = length;
        clip.playback_rate = 1.0;
        clip.clip_playback_rate = 1.0;
        clip.reversed = false;
        clip.pitch_range = Some(hifishifter_kernel::models::PitchRange {
            min: merged
                .notes
                .iter()
                .fold(127.0f32, |m, note| m.min(note.note)),
            max: merged.notes.iter().fold(0.0f32, |m, note| m.max(note.note)),
        });
    } else {
        return error_payload("clip_not_found");
    }
    tl.sync_clip_takes_from_flat();
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

/// Set / unset the **pitch source** of a MIDI take (I20); writes the authoritative data and
/// syncs the legacy mirror.
///
/// `update.pitch_source = None` turns the source off without touching notes.
/// `update.keep_indices` lets only those notes take part in derivation (others muted), in the
/// same undo step as the source.
pub(super) fn set_midi_pitch_source(
    state: &AppState,
    request: crate::state::MidiPitchSourceRequest,
) -> hifishifter_kernel::models::TimelineStatePayload {
    let clip_id = request.clip_id.clone();
    let take_id = request.take_id.clone();
    let update = request.into_update();
    let mut tl = state.timeline.lock_or_recover();
    // Validate first, checkpoint after: a failure (CAS conflict / index out of range) must not
    // leave an empty undo step.
    if let Err(error) = tl.validate_midi_pitch_source(&clip_id, take_id.as_deref(), &update) {
        return error_payload(&error);
    }
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditMidiPitchSource);
    if let Err(error) = tl.set_midi_pitch_source(&clip_id, take_id.as_deref(), update) {
        return error_payload(&error);
    }
    tl.sync_clip_takes_from_flat();
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

/// "Take from MIDI clip" (section 3.4): attach the source clip's MIDI content to the target
/// clip's active take. One command so that writing content, enabling the pitch reference and
/// refreshing the mirror share one checkpoint. The rules are optional so swapping the source
/// keeps the user's channel mask and flatten mode.
pub(super) fn attach_midi_pitch_source(
    state: &AppState,
    clip_id: String,
    source_clip_id: String,
    take_id: Option<String>,
    options: Option<hifishifter_kernel::midi_take::PitchSourceOptions>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    let request = hifishifter_kernel::state::AttachPitchSourceRequest {
        clip_id,
        source_clip_id,
        take_id,
        options,
    };
    let mut tl = state.timeline.lock_or_recover();
    // Validate first, checkpoint after: a failure (clip missing / source not MIDI) must not
    // leave an empty undo step.
    if let Err(error) = tl.validate_attach_midi_pitch_source(&request) {
        return error_payload(&error);
    }
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditMidiPitchSource);
    let outcome = match tl.attach_midi_pitch_source(
        &request.clip_id,
        &request.source_clip_id,
        request.take_id.as_deref(),
        request.options.unwrap_or_default(),
    ) {
        Ok(outcome) => outcome,
        Err(error) => return error_payload(&error),
    };
    log::info!(
        "[midi_import] pitch reference attached: {} notes from {:?}",
        outcome.note_count,
        outcome.source_name
    );
    tl.sync_clip_takes_from_flat();
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

///
/// **Bake** the pitch source into an independent clip. In-place is the default (one copy of
/// the data); baking takes a snapshot unaffected by later source edits. Both only happen on
/// explicit user request.
pub(super) fn bake_midi_pitch_source(
    state: &AppState,
    request: hifishifter_kernel::state::BakePitchSourceRequest,
) -> hifishifter_kernel::models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    // Validate first, checkpoint after (as `set_midi_pitch_source`): a failed bake leaves no
    // empty undo step.
    if let Err(error) = tl.validate_bake_midi_pitch_source(&request) {
        return error_payload(&error);
    }
    // Baking is a "source" step too: the user sees "vocal pitch line source", not "edit MIDI".
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::EditMidiPitchSource);
    let outcome = match tl.bake_midi_pitch_source(&request, "Pitch Source") {
        Ok(outcome) => outcome,
        Err(error) => return error_payload(&error),
    };
    tl.sync_clip_takes_from_flat();
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload.created_clip_ids = Some(outcome.created_clip_ids);
    payload.created_track_ids = Some(outcome.created_track_ids);
    payload
}

/// Toggle a MIDI take's audition switch (monitoring only; not exported or rendered).
pub(super) fn set_midi_preview(
    state: &AppState,
    clip_id: String,
    take_id: Option<String>,
    enabled: bool,
    gain_db: Option<f32>,
    timbre: Option<String>,
    polyphony: Option<u16>,
    channels: Option<u16>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    let mut tl = state.timeline.lock_or_recover();
    // Patch semantics: only the passed fields change; timbre/polyphony etc. are kept.
    let patch = hifishifter_kernel::midi_take::MidiPreviewPatch {
        enabled: Some(enabled),
        gain_db: gain_db.filter(|gain| gain.is_finite()),
        timbre: timbre.as_deref().and_then(|value| match value {
            "triangle" => Some(hifishifter_kernel::midi_take::MidiPreviewTimbre::Triangle),
            "saw" => Some(hifishifter_kernel::midi_take::MidiPreviewTimbre::Saw),
            "soft_sine" => Some(hifishifter_kernel::midi_take::MidiPreviewTimbre::SoftSine),
            _ => None,
        }),
        polyphony: polyphony.map(|value| value.clamp(1, 64)),
        channels,
    };
    if let Err(error) = tl.set_midi_preview_patch(&clip_id, take_id.as_deref(), patch) {
        return error_payload(&error);
    }
    tl.sync_clip_takes_from_flat();
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    payload
}

///
/// Export a MIDI take's polyphonic content directly, without flattening the pitch curve.
///
/// With `note_indices = Some(..)` only those notes are exported ("export selection"); tempo map,
/// time signature, key signature and channels are kept as-is and only track notes are filtered,
/// so the .mid still plays at the original speed in other DAWs.
pub(super) fn export_midi_take(
    state: &AppState,
    clip_id: String,
    output_path: String,
    note_indices: Option<Vec<usize>>,
) -> serde_json::Value {
    let tl = state.timeline.lock_or_recover();
    let Some(clip) = tl.clips.iter().find(|clip| clip.id == clip_id) else {
        return serde_json::json!({"ok":false,"error":"clip_not_found"});
    };
    let Some(data) = clip.midi_take.as_ref() else {
        return serde_json::json!({"ok":false,"error":"not_a_midi_take"});
    };
    let path = std::path::Path::new(&output_path);
    if !path.is_absolute() {
        return serde_json::json!({"ok":false,"error":"an absolute .mid output path is required"});
    }
    let export = match note_indices {
        None => data.clone(),
        Some(indices) => {
            let mut picked: Vec<usize> = indices
                .into_iter()
                .filter(|index| *index < data.notes.len())
                .collect();
            picked.sort_unstable();
            picked.dedup();
            if picked.is_empty() {
                return serde_json::json!({"ok":false,"error":"midi_export_empty"});
            }
            let mut filtered = data.clone();
            filtered.notes = picked
                .iter()
                .filter_map(|index| data.notes.get(*index).cloned())
                .collect();
            filtered.refresh_hash();
            filtered
        }
    };
    match hifishifter_kernel::midi_export::export_midi_take_to_file(&export, path, tl.bpm) {
        Ok(()) => serde_json::json!({"ok":true,"path":output_path}),
        Err(error) => serde_json::json!({"ok":false,"error":error}),
    }
}

/// Write a MIDI take to the system clipboard as a Standard MIDI File.
///
/// Uses `build_midi_take_bytes` (same bytes as `export_midi_take`) so "export .mid" and "copy
/// to DAW" never diverge. Drop the timeline lock before writing the clipboard: external
/// processes can hold it exclusively and force back-off retries up to about 800 ms.
pub(super) fn copy_midi_take(
    state: &AppState,
    clip_id: String,
    take_id: Option<String>,
) -> serde_json::Value {
    let (bytes, notes) = {
        let tl = state.timeline.lock_or_recover();
        let snapshot = match tl.midi_take_snapshot(&clip_id, take_id.as_deref()) {
            Ok(snapshot) => snapshot,
            Err(error) => return serde_json::json!({"ok": false, "error": error}),
        };
        let notes = snapshot.data.notes.len();
        match hifishifter_kernel::midi_export::build_midi_take_bytes(&snapshot.data, tl.bpm) {
            Ok(bytes) => (bytes, notes),
            Err(error) => return serde_json::json!({"ok": false, "error": error}),
        }
    };
    match crate::commands::reaper_clipboard::write_midi_clipboard(&bytes) {
        Ok(()) => serde_json::json!({"ok": true, "bytes": bytes.len(), "notes": notes}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    }
}

/// Encode the **selection** as SMF and write it to the system clipboard.
pub(super) fn copy_midi_notes(
    state: &AppState,
    clip_id: String,
    take_id: Option<String>,
    indices: Vec<usize>,
) -> serde_json::Value {
    let (bytes, notes) = {
        let tl = state.timeline.lock_or_recover();
        let snapshot = match tl.midi_take_snapshot(&clip_id, take_id.as_deref()) {
            Ok(snapshot) => snapshot,
            Err(error) => return serde_json::json!({"ok": false, "error": error}),
        };
        let notes = indices.len();
        match hifishifter_kernel::midi_clipboard::selection_to_smf(&snapshot.data, &indices, tl.bpm)
        {
            Ok(bytes) => (bytes, notes),
            Err(error) => return serde_json::json!({"ok": false, "error": error}),
        }
    };
    match crate::commands::reaper_clipboard::write_midi_clipboard(&bytes) {
        Ok(()) => serde_json::json!({"ok": true, "bytes": bytes.len(), "notes": notes}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    }
}

/// Read the SMF on the system clipboard and parse it into pasteable take data (**does not
/// write the timeline**).
pub(super) fn paste_midi_notes(state: &AppState, fallback_bpm: Option<f64>) -> serde_json::Value {
    let bytes = match hifishifter_clipboard::read_standard_midi_file() {
        Ok(bytes) => bytes,
        Err(error) => return serde_json::json!({"ok": false, "error": error}),
    };
    let bpm = fallback_bpm.unwrap_or_else(|| state.timeline.lock_or_recover().bpm);
    match hifishifter_kernel::midi_clipboard::parse_smf_to_take(&bytes, bpm) {
        Ok(data) => serde_json::json!({"ok": true, "data": data}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    }
}

/// Read a MIDI **file** and parse it into notes mergeable into the current take (**does not
/// write the timeline**). Separate from `paste_midi_notes` (which reads the clipboard SMF blob);
/// both share `parse_smf_to_take`, so merge/zeroing/channel behaviours have one implementation.
pub(super) fn read_midi_file_notes(
    state: &AppState,
    path: String,
    fallback_bpm: Option<f64>,
) -> serde_json::Value {
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return serde_json::json!({"ok": false, "error": format!("read failed: {error}")})
        }
    };
    let bpm = fallback_bpm.unwrap_or_else(|| state.timeline.lock_or_recover().bpm);
    match hifishifter_kernel::midi_clipboard::parse_smf_to_take(&bytes, bpm) {
        Ok(data) => serde_json::json!({"ok": true, "data": data}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    }
}

/// **Summary** of a MIDI file (the drag ghost only needs the span, not all notes). The ghost
/// width equals the imported clip length (content span, default `close_leading_gap = true`),
/// and it redraws tens of times per second, so the core caches by `(path, mtime, size)` (8
/// entries) and parses a file once.
pub(super) fn read_midi_file_summary(
    state: &AppState,
    path: String,
    fallback_bpm: Option<f64>,
) -> serde_json::Value {
    let bpm = fallback_bpm.unwrap_or_else(|| state.timeline.lock_or_recover().bpm);
    match hifishifter_kernel::midi_import::midi_file_summary(std::path::Path::new(&path), Some(bpm))
    {
        Ok(summary) => hifishifter_kernel::midi_import::midi_file_summary_payload(summary),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    }
}

/// Parse notes from a new MIDI file and replace the existing MIDI clip's `midi_note_data`,
/// `midi_pitch_bends`, `pitch_range` and duration. Returns the full timeline state payload so
/// the frontend can update its Redux store.
pub(super) fn replace_midi_clip_data(
    state: &AppState,
    clip_id: String,
    midi_path: String,
    track_indices: Vec<usize>,
    fill_gaps: Option<bool>,
    note_bpm_mode: Option<String>,
    specified_bpm: Option<f64>,
    import_midi_bpm_as_project: Option<bool>,
    clipboard_guid: Option<String>,
    close_leading_gap: Option<bool>,
) -> hifishifter_kernel::models::TimelineStatePayload {
    midi_log(format!(
        "replace_midi_clip_data: clip_id={} path={} track_indices={:?} fill_gaps={:?} close_leading_gap={:?}",
        clip_id, midi_path, track_indices, fill_gaps, close_leading_gap
    ));

    // Lock briefly to read bpm; parse the MIDI file outside the lock (as import_midi_to_pitch).
    let project_bpm = {
        let tl = state.timeline.lock_or_recover();
        tl.bpm
    };

    let (mut parse_result, _source_stem) = match resolve_midi_source(
        state,
        Some(&midi_path).filter(|s| !s.is_empty()),
        clipboard_guid.as_deref(),
        Some(project_bpm),
    ) {
        Ok((r, stem)) => (r, stem),
        Err(e) => {
            midi_log(format!("replace_midi_clip_data: parse_error={}", e));
            return error_payload(&e);
        }
    };

    let mut tl = state.timeline.lock_or_recover();

    let initial_bpm = parse_result.initial_bpm;

    let import_as_project = import_midi_bpm_as_project.unwrap_or(false);
    if import_as_project {
        set_project_bpm_syncing_tempo_map(&mut tl, initial_bpm);
    }

    let mode = note_bpm_mode.as_deref().unwrap_or("midi");
    let target_bpm: Option<f64> = match mode {
        "project" => {
            if import_as_project {
                None
            } else {
                Some(project_bpm)
            }
        }
        "specified" => specified_bpm.filter(|&b| b > 0.0 && b.is_finite()),
        _ => None,
    };

    if let Some(tbpm) = target_bpm {
        let scale = initial_bpm / tbpm;
        for track_notes in &mut parse_result.track_notes {
            for note in track_notes {
                note.start_sec *= scale;
                note.end_sec *= scale;
            }
        }
    }

    let file_stem = _source_stem.unwrap_or_else(|| "MIDI".to_string());

    let fill = fill_gaps.unwrap_or(false);

    let notes: Vec<midi_import::MidiNoteEvent> = {
        let mut all: Vec<_> = if track_indices.is_empty() {
            parse_result.track_notes.into_iter().flatten().collect()
        } else {
            track_indices
                .iter()
                .filter_map(|&idx| parse_result.track_notes.get(idx))
                .flatten()
                .cloned()
                .collect()
        };
        all.sort_by(|a, b| {
            a.start_sec
                .partial_cmp(&b.start_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        all
    };

    if notes.is_empty() {
        midi_log("replace_midi_clip_data: no_notes");
        return error_payload("no_notes_in_track");
    }

    let close_gap = close_leading_gap.unwrap_or(true);
    let last_end = notes.iter().map(|n| n.end_sec).fold(0.0f64, f64::max);
    let first_start = notes
        .iter()
        .map(|n| n.start_sec)
        .fold(f64::INFINITY, f64::min);
    let length_sec = if close_gap {
        (last_end - first_start).max(0.1)
    } else {
        last_end.max(0.1)
    };
    let normalized_notes: Vec<midi_import::MidiNoteEvent> = notes
        .into_iter()
        .map(|n| midi_import::MidiNoteEvent {
            start_sec: if close_gap {
                n.start_sec - first_start
            } else {
                n.start_sec
            },
            end_sec: if close_gap {
                n.end_sec - first_start
            } else {
                n.end_sec
            },
            note: n.note,
            velocity: n.velocity,
            channel: n.channel,
            muted: false,
            release_velocity: 0,
        })
        .collect();

    let pitch_range = {
        let min_note = normalized_notes.iter().fold(127.0f32, |m, n| m.min(n.note));
        let max_note = normalized_notes.iter().fold(0.0f32, |m, n| m.max(n.note));
        Some(hifishifter_kernel::models::PitchRange {
            min: min_note,
            max: max_note,
        })
    };

    // Replacing with the whole file content is one import (not an "edit").
    state.checkpoint_timeline(&tl, crate::state::HistoryOp::ImportMidi);

    if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == clip_id) {
        clip.name = file_stem;
        clip.length_sec = length_sec;
        clip.set_pitch_reference_notes(normalized_notes, fill);
        clip.pitch_range = pitch_range;
        clip.source_path = None;
        clip.source_path_relative = None;
        // The content is now the new file's notes in order over [0, length_sec] (source-domain
        // coordinates of invariant PN), so the consumption parameters describing the **old
        // content** must be zeroed too, or the old window (e.g. `source_start_sec = 3.0`) would
        // misalign with the new notes and the pitch line shifts or vanishes. Values match the
        // creation path of `import_midi_as_clip` and `glue_pitch_clips`.
        clip.source_start_sec = 0.0;
        clip.source_end_sec = length_sec;
        clip.playback_rate = 1.0;
        clip.reversed = false;
    } else {
        midi_log(format!(
            "replace_midi_clip_data: clip_not_found clip_id={}",
            clip_id
        ));
        return error_payload("clip_not_found");
    }

    midi_log(format!(
        "replace_midi_clip_data: replaced clip_id={} length_sec={:.3}",
        clip_id, length_sec
    ));

    let root_track_id = tl.resolve_root_track_id(
        &tl.clips
            .iter()
            .find(|c| c.id == clip_id)
            .map(|c| c.track_id.clone())
            .unwrap_or_default(),
    );
    tl.sync_clip_takes_from_flat();
    state.audio_engine.update_timeline(tl.clone());
    let mut payload = state.timeline_payload(&tl);
    payload.project = Some(state.project_meta_payload());
    drop(tl);
    if let Some(root) = root_track_id {
        hifishifter_kernel::pitch_analysis::maybe_schedule_pitch_orig(&state.timeline, &root);
    }

    if let Some(ref guid) = clipboard_guid {
        if !guid.is_empty() {
            take_clipboard_midi(state, guid);
        }
    }

    payload
}
