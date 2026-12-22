//! REAPER MIDI items: tick conversion, notes and expression events, MIDI clips.

use super::*;

// ─── MIDI conversion helpers ───

pub(super) fn midi_ticks_to_seconds(ticks: u64, ticks_per_qn: u32, bpm: f64) -> f64 {
    if ticks_per_qn == 0 || bpm <= 0.0 {
        return 0.0;
    }
    ticks as f64 / ticks_per_qn as f64 * (60.0 / bpm)
}

pub(super) fn resolve_midi_bpm(midi_source: &ReaperMidiSourceData, project_bpm: f64) -> f64 {
    if let Some(ref igntempo) = midi_source.igntempo {
        if igntempo.ignore_project {
            return igntempo.tempo.max(1.0);
        }
    }
    project_bpm.max(1.0)
}

pub(super) fn reaper_midi_events_to_notes(
    events: &[ReaperMidiEvent],
    ticks_per_qn: u32,
    bpm: f64,
) -> Vec<MidiNoteEvent> {
    let mut notes: Vec<MidiNoteEvent> = Vec::new();
    // Key: (channel << 7) | note_number, Value: (cumulative_tick_start, velocity)
    let mut active: std::collections::HashMap<u16, (u64, u8)> = std::collections::HashMap::new();
    let mut cumulative_ticks: u64 = 0;

    for event in events {
        cumulative_ticks += event.tick_offset;
        let channel = event.status & 0x0F;
        let msg_type = event.status & 0xF0;

        match msg_type {
            0x90 => {
                // Note On
                let note = event.data1;
                let velocity = event.data2;
                let key = ((channel as u16) << 7) | (note as u16);

                if velocity == 0 {
                    // Note On with velocity 0 = Note Off
                    if let Some((start_tick, start_vel)) = active.remove(&key) {
                        let start_sec = midi_ticks_to_seconds(start_tick, ticks_per_qn, bpm);
                        let end_sec = midi_ticks_to_seconds(cumulative_ticks, ticks_per_qn, bpm);
                        notes.push(MidiNoteEvent {
                            start_sec,
                            end_sec,
                            note: note as f32,
                            velocity: start_vel,
                            channel,
                            muted: false,
                            release_velocity: 0,
                        });
                    }
                } else {
                    // Note On: close an already active note of the same key first
                    if let Some((start_tick, start_vel)) = active.remove(&key) {
                        let start_sec = midi_ticks_to_seconds(start_tick, ticks_per_qn, bpm);
                        let end_sec = midi_ticks_to_seconds(cumulative_ticks, ticks_per_qn, bpm);
                        notes.push(MidiNoteEvent {
                            start_sec,
                            end_sec,
                            note: note as f32,
                            velocity: start_vel,
                            channel,
                            muted: false,
                            release_velocity: 0,
                        });
                    }
                    active.insert(key, (cumulative_ticks, velocity));
                }
            }
            0x80 => {
                // Note Off
                let note = event.data1;
                let key = ((channel as u16) << 7) | (note as u16);
                if let Some((start_tick, start_vel)) = active.remove(&key) {
                    let start_sec = midi_ticks_to_seconds(start_tick, ticks_per_qn, bpm);
                    let end_sec = midi_ticks_to_seconds(cumulative_ticks, ticks_per_qn, bpm);
                    notes.push(MidiNoteEvent {
                        start_sec,
                        end_sec,
                        note: note as f32,
                        velocity: start_vel,
                        channel,
                        muted: false,
                        release_velocity: 0,
                    });
                }
            }
            _ => {
                // CC, pitch bend, program change etc. are not handled here
            }
        }
    }

    // Close notes that are still active
    let remaining: Vec<(u16, u64, u8)> = active
        .into_iter()
        .map(|(k, (tick, vel))| (k, tick, vel))
        .collect();
    for (key, start_tick, velocity) in remaining {
        let note = (key & 0x7F) as u8;
        let channel = (key >> 7) as u8;
        let start_sec = midi_ticks_to_seconds(start_tick, ticks_per_qn, bpm);
        let end_sec = midi_ticks_to_seconds(cumulative_ticks, ticks_per_qn, bpm);
        notes.push(MidiNoteEvent {
            start_sec,
            end_sec,
            note: note as f32,
            velocity,
            channel,
            muted: false,
            release_velocity: 0,
        });
    }

    notes.sort_by(|a, b| {
        a.start_sec
            .partial_cmp(&b.start_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    notes
}

/// Converts CC / pitch bend / program change / aftertouch events of a REAPER MIDI source into
/// expression events. Timing uses the same delta-tick accumulation as notes; the result stays in
/// source-domain absolute seconds (the caller applies SOFFS / reverse / first-note alignment).
pub(super) fn reaper_midi_events_to_expression(
    events: &[ReaperMidiEvent],
    ticks_per_qn: u32,
    bpm: f64,
) -> Vec<MidiExpressionEvent> {
    let mut out = Vec::new();
    let mut cumulative_ticks: u64 = 0;
    for event in events {
        cumulative_ticks += event.tick_offset;
        let channel = event.status & 0x0F;
        let kind = match event.status & 0xF0 {
            0xB0 => Some(MidiExpressionKind::ControlChange {
                channel,
                controller: event.data1,
                value: event.data2,
            }),
            0xE0 => Some(MidiExpressionKind::PitchBend {
                channel,
                value: (((event.data2 as i16) << 7) | event.data1 as i16) - 8192,
            }),
            0xC0 => Some(MidiExpressionKind::ProgramChange {
                channel,
                program: event.data1,
            }),
            0xD0 => Some(MidiExpressionKind::ChannelAftertouch {
                channel,
                value: event.data1,
            }),
            0xA0 => Some(MidiExpressionKind::PolyAftertouch {
                channel,
                key: event.data1,
                value: event.data2,
            }),
            _ => None,
        };
        if let Some(kind) = kind {
            out.push(MidiExpressionEvent {
                time_sec: midi_ticks_to_seconds(cumulative_ticks, ticks_per_qn, bpm),
                kind,
            });
        }
    }
    out
}

pub(super) fn process_midi_item(
    item: &ReaperItem,
    take: &ReaperTake,
    track_id: &str,
    time_offset: f64,
    midi_source: &ReaperMidiSourceData,
    project_bpm: f64,
    clips: &mut Vec<Clip>,
    reaper_group_map: &mut HashMap<i32, Vec<String>>,
) {
    let bpm = resolve_midi_bpm(midi_source, project_bpm);

    let mut notes = reaper_midi_events_to_notes(&midi_source.events, midi_source.ticks_per_qn, bpm);
    let mut expression =
        reaper_midi_events_to_expression(&midi_source.events, midi_source.ticks_per_qn, bpm);

    if notes.is_empty() {
        return;
    }

    // Apply SOFFS and PLAYRATE
    let soffs = take.s_offs.max(0.0);
    let raw_play_rate = take.play_rate.first().copied().unwrap_or(1.0);
    let reversed_playback = raw_play_rate < 0.0;
    let play_rate = raw_play_rate.abs().max(0.01);

    for note in &mut notes {
        note.start_sec -= soffs;
        note.end_sec -= soffs;
    }
    for event in &mut expression {
        event.time_sec -= soffs;
    }

    let item_length = clamp_import_length(item.length);

    // Filter out notes entirely outside the window (source time window)
    notes.retain(|n| n.end_sec > 0.0 && n.start_sec < item_length * play_rate);

    // Reverse (PLAYRATE < 0): the source window content is mirrored, consistent with the audio
    // path; never drop the PLAYRATE sign silently.
    if reversed_playback {
        let span = item_length * play_rate;
        for note in &mut notes {
            let s = note.start_sec.clamp(0.0, span);
            let e = note.end_sec.clamp(0.0, span);
            note.start_sec = span - e;
            note.end_sec = span - s;
        }
        notes.retain(|n| n.end_sec > n.start_sec + 1e-6);
        notes.sort_by(|a, b| {
            a.start_sec
                .partial_cmp(&b.start_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for event in &mut expression {
            event.time_sec = (span - event.time_sec).clamp(0.0, span);
        }
        expression.retain(|event| event.time_sec >= 0.0 && event.time_sec <= span);
    }

    if notes.is_empty() {
        return;
    }

    // Normalise so the earliest note starts at clip-relative 0
    let first_start = notes
        .iter()
        .map(|n| n.start_sec)
        .fold(f64::INFINITY, f64::min);
    for note in &mut notes {
        note.start_sec -= first_start;
        note.end_sec -= first_start;
    }
    expression.retain(|event| event.time_sec >= first_start - 1e-9);
    for event in &mut expression {
        event.time_sec = (event.time_sec - first_start).max(0.0);
    }
    expression.sort_by(|a, b| a.time_sec.total_cmp(&b.time_sec));

    let min_note = notes.iter().fold(127.0f32, |m, n| m.min(n.note));
    let max_note = notes.iter().fold(0.0f32, |m, n| m.max(n.note));

    let item_muted = item.mute.first().copied().unwrap_or(0) != 0;
    // MIDI take volume envelopes are not consumed in v1 (see the MIDI branch of process_item), but
    // the knob is neutralised the same way when a VOLENV is active.
    let take_gain = take_linear_gain(item, take, take_volume_envelope_active(take));
    let clip_start = clamp_import_position(item.position) + time_offset;

    let clip_id = new_clip_id();
    let clip_name = if take.name.is_empty() {
        let short_id = clip_id.strip_prefix("clip_").unwrap_or(&clip_id);
        format!("MIDI {}", short_id)
    } else {
        take.name.clone()
    };

    clips.push({
        let mut clip = Clip::default();
        clip.set_content_id(None);
        clip.loop_period_sec = None;
        clip.takes = vec![];
        clip.active_take_id = None;
        clip.id = clip_id.clone();
        clip.group_id = None;
        clip.track_id = track_id.to_string();
        clip.name = clip_name;
        clip.start_sec = clip_start;
        clip.length_sec = item_length.max(0.1);
        clip.color = "cyan".to_string();
        clip.set_source_path(None);
        clip.set_source_path_relative(None);
        clip.set_duration_sec(None);
        clip.set_duration_frames(None);
        clip.set_source_sample_rate(None);
        clip.set_source_file_mtime(None);
        clip.set_source_file_size(None);
        clip.set_source_file_fingerprint(None);
        clip.set_waveform_preview(None);
        clip.set_pitch_range(Some(PitchRange {
            min: min_note,
            max: max_note,
        }));
        clip.set_gain(convert_volume(take_gain));
        clip.clip_gain = convert_volume(item_trim_gain(item));
        clip.muted = item_muted;
        clip.set_source_start_sec(0.0);
        clip.set_source_end_sec(item_length * play_rate);
        clip.set_playback_rate(play_rate as f32);
        clip.clip_playback_rate = 1.0;
        clip.set_reversed(false);
        clip.set_channel_mode(0);
        clip.set_source_channels(None);
        // A MIDI item has no source media to loop; Loop stays off.
        clip.set_loop_enabled(false);
        // REAPER SNAPOFFS: offset from the item start, clamped to the Clip length.
        clip.snap_offset_sec = item.snap_offs.max(0.0).min(item_length.max(0.0));
        clip.fade_in_sec = 0.0;
        clip.fade_out_sec = 0.0;
        clip.fade_in_shape = 0.0;
        clip.fade_out_shape = 0.0;
        clip.fade_in_dir = 0.0;
        clip.fade_out_dir = 0.0;
        clip.fade_in_s = 0.0;
        clip.fade_out_s = 0.0;
        clip.fade_in_curve = String::new();
        clip.fade_out_curve = String::new();
        clip.auto_fade_in_sec = 0.0;
        clip.auto_fade_out_sec = 0.0;
        clip.extra_curves = None;
        clip.extra_params = None;
        clip.formant_morph = None;
        clip.set_projected_midi_take(Some({
            let mut data = midi_take::MidiTakeData::from_legacy_notes(
                notes.clone(),
                false,
                "MIDI".to_string(),
            );
            data.expression = expression;
            data.ticks_per_beat = midi_source.ticks_per_qn.min(u16::MAX as u32) as u16;
            data.source_bpm = bpm;
            data.length_sec = item_length * play_rate;
            data.refresh_hash();
            data
        }));
        clip.set_midi_note_data(Some(notes));
        clip.set_midi_fill_gaps(false);
        clip
    });

    if let Some(gid) = item.group_id {
        reaper_group_map.entry(gid).or_default().push(clip_id);
    }
}
