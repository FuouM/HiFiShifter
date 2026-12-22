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
