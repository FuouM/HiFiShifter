use super::TempoTickConverter;
use crate::midi_take::PitchSourceState;
use crate::state::{TempoPointData, TimelineState};

fn point(id: &str, position_sec: f64, bpm: f64) -> TempoPointData {
    TempoPointData {
        id: id.to_string(),
        position_sec,
        bpm,
        numerator: Some(4),
        denominator: Some(4),
        scale: None,
    }
}

fn converter_with(points: &[TempoPointData], fallback_bpm: f64) -> TempoTickConverter {
    let mut timeline = TimelineState::default();
    timeline.tempo_map = Some(points.to_vec());
    TempoTickConverter::new(&timeline, fallback_bpm)
}

#[test]
fn fallback_converts_at_constant_tempo() {
    let converter = TempoTickConverter::new(&TimelineState::default(), 90.0);
    // 90 BPM = 1.5 beat/s × 480 ticks/beat = 720 ticks/s.
    assert_eq!(converter.sec_to_ticks(0.0), 0);
    assert_eq!(converter.sec_to_ticks(1.0), 720);
    assert_eq!(converter.sec_to_ticks(2.5), 1_800);
    assert_eq!(converter.sec_to_ticks(-5.0), 0);
}

#[test]
fn integrates_each_segment_at_its_own_bpm() {
    let points = [
        point("a", 0.0, 120.0),
        point("b", 10.0, 60.0),
        point("c", 20.0, 180.0),
    ];
    let converter = converter_with(&points, 120.0);
    assert_eq!(converter.sec_to_ticks(0.0), 0);
    // At a change-point boundary the previous segment's BPM still applies.
    assert_eq!(converter.sec_to_ticks(10.0), 9_600);
    assert_eq!(converter.sec_to_ticks(15.0), 12_000);
    assert_eq!(converter.sec_to_ticks(20.0), 14_400);
    assert_eq!(converter.sec_to_ticks(21.0), 15_840);
}

#[test]
fn sorts_points_before_integration() {
    let points = [
        point("c", 20.0, 180.0),
        point("b", 10.0, 60.0),
        point("a", 0.0, 120.0),
    ];
    let converter = converter_with(&points, 120.0);
    assert_eq!(converter.sec_to_ticks(15.0), 12_000);
    assert_eq!(converter.sec_to_ticks(21.0), 15_840);
}

#[test]
fn duplicate_positions_keep_the_last_bpm_after_the_boundary() {
    let points = [
        point("a", 0.0, 120.0),
        point("b", 10.0, 60.0),
        point("b2", 10.0, 180.0),
        point("c", 20.0, 120.0),
    ];
    let converter = converter_with(&points, 120.0);
    assert_eq!(converter.sec_to_ticks(10.0), 9_600);
    assert_eq!(converter.sec_to_ticks(15.0), 16_800);
    assert_eq!(converter.sec_to_ticks(21.0), 24_960);
}

#[test]
fn inserts_fallback_point_when_map_does_not_start_at_zero() {
    let points = [point("a", 5.0, 120.0)];
    let converter = converter_with(&points, 90.0);
    assert_eq!(converter.sec_to_ticks(4.0), 2_880);
    assert_eq!(converter.sec_to_ticks(5.0), 3_600);
    assert_eq!(converter.sec_to_ticks(6.0), 4_560);
}

#[test]
fn non_compose_export_reads_midi_clip_fallback() {
    use super::{read_pitch_for_export, MidiExportTrackEntry, EXPORT_FRAME_PERIOD_MS};
    use crate::midi_import::MidiNoteEvent;

    let mut timeline = TimelineState::default();
    let root_id = timeline.tracks[0].id.clone();
    timeline.ensure_params_for_root(&root_id);
    assert!(timeline.params_by_root_track.contains_key(&root_id));

    let clip_id = timeline.add_clip(
        Some(root_id.clone()),
        Some("MIDI Clip".to_string()),
        Some(0.0),
        Some(2.0),
        None,
        Default::default(),
    );
    if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
        clip.midi_note_data = Some(vec![MidiNoteEvent {
            start_sec: 0.5,
            end_sec: 1.0,
            note: 60.0,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        }]);
    }

    let entry = MidiExportTrackEntry {
        track_id: root_id.clone(),
        root_track_id: root_id,
        name: "MIDI Clip".to_string(),
        start_sec: 0.0,
        end_sec: 2.0,
        clip_id: Some(clip_id),
    };

    // Even with Compose off and an empty track-level curve, clip-level reading is used.
    let (pitch, fp) = read_pitch_for_export(&timeline, &entry).expect("clip fallback export");
    assert_eq!(fp, EXPORT_FRAME_PERIOD_MS);
    assert!(pitch.iter().any(|value| *value > 0.0));
}

/// "Copy MIDI to clipboard" and "export .mid" must be byte-identical in source.
///
/// Pins three things: the bytes parse back with midly; the note count matches; tempo / time
/// signature / key signature live in the conductor track (Format 1), not the single track.
#[test]
fn build_midi_take_bytes_round_trips_through_midly() {
    let notes = vec![
        crate::midi_import::MidiNoteEvent {
            start_sec: 0.0,
            end_sec: 0.5,
            note: 60.0,
            velocity: 100,
            channel: 0,
            muted: false,
            release_velocity: 0,
        },
        crate::midi_import::MidiNoteEvent {
            start_sec: 0.5,
            end_sec: 1.0,
            note: 64.0,
            velocity: 90,
            channel: 0,
            muted: false,
            release_velocity: 0,
        },
    ];
    let mut data = crate::midi_take::MidiTakeData::from_legacy_notes(notes, false, "T".into());
    data.pitch_source = PitchSourceState::default();
    data.source_bpm = 120.0;
    data.ticks_per_beat = 480;
    data.length_sec = 1.0;
    data.tempo_map = vec![crate::midi_take::MidiTempoEvent {
        time_sec: 0.0,
        bpm: 120.0,
    }];
    data.time_signatures = vec![crate::midi_take::MidiTimeSignatureEvent {
        time_sec: 0.0,
        numerator: 3,
        denominator: 4,
    }];
    data.key_signatures = vec![crate::midi_take::MidiKeySignatureEvent {
        time_sec: 0.0,
        sharps_flats: -3,
        minor: true,
    }];

    let bytes = super::build_midi_take_bytes(&data, 120.0).expect("encode");
    let smf = midly::Smf::parse(&bytes).expect("parse");
    assert_eq!(smf.header.format, midly::Format::Parallel);
    assert_eq!(smf.tracks.len(), 2);

    let mut note_on = 0;
    let mut tempos = 0;
    let mut time_sigs = 0;
    let mut key_sigs = 0;
    for track in &smf.tracks {
        for event in track {
            match event.kind {
                midly::TrackEventKind::Midi {
                    message: midly::MidiMessage::NoteOn { vel, .. },
                    ..
                } if vel.as_int() > 0 => note_on += 1,
                midly::TrackEventKind::Meta(midly::MetaMessage::Tempo(_)) => tempos += 1,
                midly::TrackEventKind::Meta(midly::MetaMessage::TimeSignature(..)) => {
                    time_sigs += 1
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::KeySignature(sf, minor)) => {
                    assert_eq!(sf, -3);
                    assert!(minor);
                    key_sigs += 1;
                }
                _ => {}
            }
        }
    }
    assert_eq!(note_on, 2);
    assert_eq!(tempos, 1);
    assert_eq!(time_sigs, 1);
    assert_eq!(key_sigs, 1);
}

// ── Characterization fixtures for the pitch-curve export path ───────────

fn event_snapshot(events: &[midly::TrackEvent<'static>]) -> serde_json::Value {
    use midly::{MidiMessage, TrackEventKind};
    let mut tick = 0u64;
    let mut out = Vec::with_capacity(events.len());
    for event in events {
        tick += event.delta.as_int() as u64;
        let body = match &event.kind {
            TrackEventKind::Midi { channel, message } => match message {
                MidiMessage::ProgramChange { program } => serde_json::json!({
                    "t": tick, "type": "program", "channel": channel.as_int(), "program": program.as_int()
                }),
                MidiMessage::Controller { controller, value } => serde_json::json!({
                    "t": tick, "type": "cc", "channel": channel.as_int(),
                    "controller": controller.as_int(), "value": value.as_int()
                }),
                MidiMessage::NoteOn { key, vel } => serde_json::json!({
                    "t": tick, "type": "note_on", "channel": channel.as_int(),
                    "key": key.as_int(), "vel": vel.as_int()
                }),
                MidiMessage::NoteOff { key, vel } => serde_json::json!({
                    "t": tick, "type": "note_off", "channel": channel.as_int(),
                    "key": key.as_int(), "vel": vel.as_int()
                }),
                MidiMessage::PitchBend { bend } => serde_json::json!({
                    "t": tick, "type": "pitch_bend", "channel": channel.as_int(),
                    "bend": bend.0.as_int()
                }),
                _ => serde_json::json!({"t": tick, "type": "other"}),
            },
            _ => serde_json::json!({"t": tick, "type": "other"}),
        };
        out.push(body);
    }
    serde_json::Value::Array(out)
}

fn export_curve_fixture(values: &[f32]) -> serde_json::Value {
    let timeline = TimelineState::default();
    let converter = TempoTickConverter::new(&timeline, 120.0);
    let candidates = super::collect_legacy_candidates(values, 5.0, 0);
    // These goldens freeze the event stream with pitch bend on; the default (off) is covered by
    // emit_note_events_without_pitch_bend_writes_only_notes.
    let events = super::emit_note_events(&candidates, 5.0, 0.0, 0, &converter, true);
    event_snapshot(&events)
}

#[test]
fn legacy_candidate_slices_keep_global_indices_and_local_smoothing() {
    use super::{collect_legacy_candidates, CandidateOrigin};
    let candidates = collect_legacy_candidates(&[60.0f32; 20], 5.0, 7);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].start_idx, 7);
    assert_eq!(candidates[0].end_idx, 27);
    assert_eq!(candidates[0].origin, CandidateOrigin::Legacy);
    assert_eq!(candidates[0].pitches.len(), 20);
    assert!(candidates[0].pitches.iter().all(|value| *value == 60.0));
    // A candidate generated from a range smooths only that range.
    let narrowed = super::candidate_for_range(
        &[50.0f32, 60.0, 60.0, 60.0, 40.0],
        1,
        4,
        CandidateOrigin::Game,
    )
    .expect("candidate");
    assert_eq!(narrowed.start_idx, 1);
    assert_eq!(narrowed.end_idx, 4);
    assert!(narrowed.pitches.iter().all(|value| *value == 60.0));
    assert_eq!(narrowed.min_pitch, 60.0);
    assert_eq!(narrowed.max_pitch, 60.0);
}

#[test]
fn base_semitone_follows_the_dominant_pitch_not_the_span_midpoint() {
    use super::{candidate_for_range, CandidateOrigin};
    // 40 frames at 60 plus one glitched frame at 24 (typical of FCPE at an unvoiced edge).
    // The midpoint (42) would detune the whole note.
    let mut values = vec![60.0f32; 40];
    values.push(24.0);
    let candidate =
        candidate_for_range(&values, 0, values.len(), CandidateOrigin::Game).expect("candidate");
    assert!(
        candidate.min_pitch < 50.0,
        "outlier must still reach min_pitch"
    );
    assert_ne!(
        ((candidate.min_pitch + candidate.max_pitch) / 2.0).round(),
        60.0,
        "the old midpoint rule is the bug being fixed"
    );
    assert_eq!(candidate.base_semitone(), 60);
}

#[test]
fn pitch_bend_range_ignores_a_single_frame_outlier() {
    use super::{candidate_for_range, pitch_bend_range_semitones, CandidateOrigin};
    let mut values = vec![60.0f32; 40];
    values.push(24.0);
    let candidate =
        candidate_for_range(&values, 0, values.len(), CandidateOrigin::Game).expect("candidate");
    // Two glitched frames must not push the whole track to the 24-semitone limit.
    assert_eq!(pitch_bend_range_semitones(&[candidate]), (2, false));
}

#[test]
fn slide_bend_option_keeps_a_wide_glide_in_one_candidate() {
    use super::{collect_legacy_candidates, collect_legacy_candidates_with_options};
    let mut values = vec![60.0f32; 20];
    values.extend((1..=200).map(|i| 60.0 + i as f32 * 0.04));
    values.extend(std::iter::repeat_n(68.0, 20));

    let split = collect_legacy_candidates(&values, 5.0, 0);
    assert!(
        split.len() > 2,
        "default segmentation splits the glide into {} candidates",
        split.len()
    );

    let merged = collect_legacy_candidates_with_options(&values, 5.0, 0, true);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].start_idx, 0);
    assert_eq!(merged[0].end_idx, merged[1].start_idx);
    assert!(merged[1].start_idx >= 200);
    assert!(merged[0].max_pitch - merged[0].min_pitch > 7.0);
    // 60 and 68 tie in the histogram; 60 is closer to the median. The range is the 95th
    // percentile of |pitch - base|: 8 semitones.
    assert_eq!(super::pitch_bend_range_semitones(&merged), (8, false));
}

#[test]
fn emit_note_events_without_pitch_bend_writes_only_notes() {
    let wide = super::candidate_for_range(
        &[60.0, 61.0, 62.0, 63.0, 64.0, 65.0, 66.0],
        0,
        7,
        super::CandidateOrigin::Game,
    )
    .expect("wide candidate");
    let converter = TempoTickConverter::new(&TimelineState::default(), 120.0);
    let disabled = super::emit_note_events(&[wide.clone()], 5.0, 0.0, 0, &converter, false);
    assert!(disabled.iter().any(|event| matches!(
        event.kind,
        midly::TrackEventKind::Midi {
            message: midly::MidiMessage::NoteOn { .. },
            ..
        }
    )));
    assert!(
        disabled.iter().all(|event| !matches!(
            event.kind,
            midly::TrackEventKind::Midi {
                message: midly::MidiMessage::PitchBend { .. }
                    | midly::MidiMessage::Controller { .. },
                ..
            }
        )),
        "disabled pitch bend must not emit PitchBend or RPN controllers"
    );

    let enabled = super::emit_note_events(&[wide], 5.0, 0.0, 0, &converter, true);
    assert!(enabled.iter().any(|event| matches!(
        event.kind,
        midly::TrackEventKind::Midi {
            message: midly::MidiMessage::PitchBend { .. },
            ..
        }
    )));
    assert!(enabled.iter().any(|event| matches!(
        event.kind,
        midly::TrackEventKind::Midi {
            message: midly::MidiMessage::Controller { .. },
            ..
        }
    )));
}

#[test]
fn characterization_golden_fixtures() {
    let pattern = [60.0f32, 60.1, 60.2, 60.1, 60.0, 59.9, 59.8, 59.9];
    let mut two_notes = vec![60.0f32; 30];
    two_notes.extend(std::iter::repeat_n(0.0, 20));
    two_notes.extend(std::iter::repeat_n(64.0, 30));
    let cases: [(&str, Vec<f32>); 6] = [
        ("single_tone", vec![60.0f32; 40]),
        (
            "vibrato",
            pattern.iter().copied().cycle().take(192).collect(),
        ),
        ("glide", (0..60).map(|i| 60.0 + i as f32 * 0.02).collect()),
        ("two_notes", two_notes),
        ("same_pitch", vec![60.0f32; 100]),
        ("short_note", vec![60.0f32; 10]),
    ];
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/midi_export");
    for (name, values) in cases {
        let actual = export_curve_fixture(&values);
        let raw = std::fs::read_to_string(dir.join(format!("{name}.json")))
            .unwrap_or_else(|error| panic!("read golden {name}: {error}"));
        let expected: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(actual, expected, "characterization fixture {name} changed");
    }
}

#[test]
fn track_pitch_read_exposes_the_frame_aligned_origin() {
    use super::{read_pitch_for_track, MidiExportTrackEntry};
    let mut timeline = TimelineState::default();
    let root = timeline.tracks[0].id.clone();
    timeline.ensure_params_for_root(&root);
    if let Some(params) = timeline.params_by_root_track.get_mut(&root) {
        params.pitch_orig = vec![60.0; 32];
        params.pitch_edit = vec![0.0; 32];
    }
    let entry = MidiExportTrackEntry {
        track_id: root.clone(),
        root_track_id: root,
        name: "Lead".into(),
        start_sec: 0.007,
        end_sec: 0.100,
        clip_id: None,
    };
    let (_, frame_period_ms, origin_sec) = read_pitch_for_track(&timeline, &entry).unwrap();
    assert_eq!(frame_period_ms, 5.0);
    assert!((origin_sec - 0.005).abs() < 1e-12);
}

#[test]
fn old_export_requests_default_to_auto_segmentation() {
    let request: super::MidiExportRequest = serde_json::from_value(serde_json::json!({
        "outputPath": "out.mid",
        "tracks": [],
        "bpm": 120.0,
        "beatsPerBar": 4,
        "baseScale": "C",
        "projectScaleNotes": []
    }))
    .unwrap();
    assert_eq!(
        request.segmentation_mode,
        super::PitchMidiSegmentationMode::Auto
    );
    assert!(!request.export_slides_as_pitch_bend);
    assert!(!request.move_export_region_to_start);
    let explicit: super::MidiExportRequest = serde_json::from_value(serde_json::json!({
        "outputPath": "out.mid",
        "tracks": [],
        "bpm": 120.0,
        "beatsPerBar": 4,
        "baseScale": "C",
        "projectScaleNotes": [],
        "segmentationMode": "legacy",
        "exportSlidesAsPitchBend": true,
        "moveExportRegionToStart": true
    }))
    .unwrap();
    assert_eq!(
        explicit.segmentation_mode,
        super::PitchMidiSegmentationMode::Legacy
    );
    assert!(explicit.export_slides_as_pitch_bend);
    assert!(explicit.move_export_region_to_start);
}

#[test]
fn export_region_window_spans_all_track_entries() {
    let entry = |start_sec, end_sec| super::MidiExportTrackEntry {
        track_id: "t".into(),
        root_track_id: "t".into(),
        name: "Lead".into(),
        start_sec,
        end_sec,
        clip_id: None,
    };
    assert_eq!(
        super::export_region_window(&[entry(2.0, 3.0), entry(0.5, 1.0)]),
        Some((0.5, 3.0))
    );
    assert_eq!(super::export_region_window(&[]), None);
    assert_eq!(super::export_region_window(&[entry(1.0, 1.0)]), None);
}

fn shift_timeline_with_pitch() -> (TimelineState, String) {
    let mut timeline = TimelineState::default();
    let root = timeline.tracks[0].id.clone();
    timeline.ensure_params_for_root(&root);
    if let Some(params) = timeline.params_by_root_track.get_mut(&root) {
        params.pitch_orig = vec![60.0; 800];
        params.pitch_edit = vec![0.0; 800];
    }
    (timeline, root)
}

fn parse_shift_fixture(
    path: &std::path::Path,
) -> (
    Vec<(u64, u32)>,
    Vec<(u64, u8, u8)>,
    Vec<(u64, i8, bool)>,
    Vec<(usize, u64, u8)>,
    Vec<(usize, u64, u8)>,
) {
    let bytes = std::fs::read(path).expect("read midi");
    let smf = midly::Smf::parse(&bytes).expect("parse midi");
    let mut tempos = Vec::new();
    let mut time_signatures = Vec::new();
    let mut key_signatures = Vec::new();
    let mut notes = Vec::new();
    let mut note_offs = Vec::new();
    for (index, track) in smf.tracks.iter().enumerate() {
        let mut tick = 0u64;
        for event in track {
            tick += event.delta.as_int() as u64;
            match &event.kind {
                midly::TrackEventKind::Meta(midly::MetaMessage::Tempo(us)) => {
                    tempos.push((tick, us.as_int()));
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::TimeSignature(
                    numerator,
                    denominator,
                    ..,
                )) => {
                    time_signatures.push((tick, *numerator, *denominator));
                }
                midly::TrackEventKind::Meta(midly::MetaMessage::KeySignature(sf, minor)) => {
                    key_signatures.push((tick, *sf, *minor));
                }
                midly::TrackEventKind::Midi {
                    message: midly::MidiMessage::NoteOn { key, vel },
                    ..
                } if vel.as_int() > 0 => {
                    notes.push((index, tick, key.as_int()));
                }
                midly::TrackEventKind::Midi {
                    message: midly::MidiMessage::NoteOff { key, .. },
                    ..
                } => {
                    note_offs.push((index, tick, key.as_int()));
                }
                _ => {}
            }
        }
    }
    (tempos, time_signatures, key_signatures, notes, note_offs)
}

#[test]
fn move_region_to_start_rebases_notes_and_the_region_tempo_map() {
    let (timeline, root) = shift_timeline_with_pitch();
    let mut timeline = timeline;
    timeline.tempo_map = Some(vec![
        TempoPointData {
            id: "p0".into(),
            position_sec: 0.0,
            bpm: 120.0,
            numerator: Some(4),
            denominator: Some(4),
            scale: None,
        },
        TempoPointData {
            id: "p1".into(),
            position_sec: 0.5,
            bpm: 60.0,
            numerator: Some(3),
            denominator: Some(4),
            scale: Some(crate::state::TempoScaleData {
                key: Some("G".into()),
                name: None,
                notes: None,
            }),
        },
        TempoPointData {
            id: "p2".into(),
            position_sec: 1.5,
            bpm: 240.0,
            numerator: Some(5),
            denominator: Some(8),
            scale: None,
        },
        TempoPointData {
            id: "p3".into(),
            position_sec: 2.5,
            bpm: 180.0,
            numerator: Some(4),
            denominator: Some(4),
            scale: None,
        },
    ]);
    let dir = std::env::temp_dir().join(format!("hfs-pitch-midi-shift-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let make_request = |file: &str, move_export_region_to_start: bool| super::MidiExportRequest {
        output_path: dir.join(file).to_string_lossy().to_string(),
        tracks: vec![super::MidiExportTrackEntry {
            track_id: root.clone(),
            root_track_id: root.clone(),
            name: "Lead".into(),
            start_sec: 1.0,
            end_sec: 2.0,
            clip_id: None,
        }],
        bpm: 120.0,
        beats_per_bar: 4,
        base_scale: "C".into(),
        project_scale_notes: vec![],
        segmentation_mode: super::PitchMidiSegmentationMode::Legacy,
        export_slides_as_pitch_bend: false,
        move_export_region_to_start,
    };

    let shifted = super::export_pitch_to_midi(&timeline, make_request("shifted.mid", true));
    assert_eq!(shifted["ok"], true, "{shifted}");
    let (tempos, time_signatures, key_signatures, notes, note_offs) =
        parse_shift_fixture(&dir.join("shifted.mid"));
    // 60 BPM, 3/4 and G major are in effect at the region start, so they become the state at
    // tick 0; the change at 1.5 s moves to 0.5 s, which is tick 240 at 60 BPM.
    assert_eq!(tempos, vec![(0, 1_000_000), (240, 250_000)]);
    assert_eq!(time_signatures, vec![(0, 3, 2), (240, 5, 3)]);
    assert_eq!(key_signatures, vec![(0, 1, false)]);
    // The change at 2.5 s is outside the region and is not written.
    assert_eq!(notes, vec![(1, 0, 60)]);
    // The end at 1.0 s: 0.5 s at 60 BPM is 240 ticks, 0.5 s at 240 BPM another 960.
    assert_eq!(note_offs, vec![(1, 1200, 60)]);

    let absolute = super::export_pitch_to_midi(&timeline, make_request("absolute.mid", false));
    assert_eq!(absolute["ok"], true, "{absolute}");
    let (tempos, _, _, notes, note_offs) = parse_shift_fixture(&dir.join("absolute.mid"));
    // Option off: absolute project time (1.0 s is tick 720) and the whole Tempo Map.
    assert_eq!(notes, vec![(1, 720, 60)]);
    assert_eq!(note_offs, vec![(1, 1920, 60)]);
    assert_eq!(tempos.len(), 4);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn move_region_to_start_without_tempo_map_starts_from_zero_at_fallback_bpm() {
    let (mut timeline, root) = shift_timeline_with_pitch();
    timeline.tempo_map = None;
    let dir =
        std::env::temp_dir().join(format!("hfs-pitch-midi-shift-nomap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let request = super::MidiExportRequest {
        output_path: dir.join("shifted.mid").to_string_lossy().to_string(),
        tracks: vec![super::MidiExportTrackEntry {
            track_id: root.clone(),
            root_track_id: root,
            name: "Lead".into(),
            start_sec: 1.0,
            end_sec: 1.5,
            clip_id: None,
        }],
        bpm: 120.0,
        beats_per_bar: 4,
        base_scale: "C".into(),
        project_scale_notes: vec![],
        segmentation_mode: super::PitchMidiSegmentationMode::Legacy,
        export_slides_as_pitch_bend: false,
        move_export_region_to_start: true,
    };
    let result = super::export_pitch_to_midi(&timeline, request);
    assert_eq!(result["ok"], true, "{result}");
    let (tempos, _, _, notes, note_offs) = parse_shift_fixture(&dir.join("shifted.mid"));
    assert_eq!(tempos, vec![(0, 500_000)]);
    assert_eq!(notes, vec![(1, 0, 60)]);
    assert_eq!(note_offs, vec![(1, 480, 60)]);
    std::fs::remove_dir_all(&dir).ok();
}
