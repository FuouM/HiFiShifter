//! The MIDI-as-clip helpers, replayed by the TypeScript port (stage E7d):
//! `build_tempo_map_points_from_midi` (tempo clamps, meter and key validation, events merged
//! within 1 µs, the point inserted at 0 with the fallbacks, the import switches, SMPTE timing)
//! and `split_notes_into_non_overlapping_groups` (ties, touching notes, group ends), on
//! hand-built parse results. The commands themselves are pinned by the app crate's
//! `midi-clip-import-trace.json`.
//!
//! The TS test (`frontend/src/tsBackend/kernel/midiClipImport.parity.test.ts`) builds the same
//! inputs and must produce the same outputs. Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test
//! ts_port_midi_clip_import`.

mod ts_port_support;

use hifishifter_kernel::midi_import::{
    build_tempo_map_points_from_midi, split_notes_into_non_overlapping_groups, MidiNoteEvent,
    MidiParseResult,
};
use serde_json::{json, Value};
use ts_port_support::check_fixture;

fn parse_result(input: &Value) -> MidiParseResult {
    let pairs = |key: &str| input[key].as_array().cloned().unwrap_or_default();
    MidiParseResult {
        tracks: vec![],
        track_notes: vec![],
        track_data: vec![],
        initial_bpm: 120.0,
        has_tempo: true,
        tempo_events: pairs("tempo")
            .iter()
            .map(|e| (e[0].as_u64().unwrap(), e[1].as_f64().unwrap()))
            .collect(),
        time_signature_events: pairs("ts")
            .iter()
            .map(|e| {
                (
                    e[0].as_u64().unwrap(),
                    e[1].as_u64().unwrap() as u32,
                    e[2].as_u64().unwrap() as u32,
                )
            })
            .collect(),
        key_signature_events: pairs("key")
            .iter()
            .map(|e| (e[0].as_u64().unwrap(), e[1].as_i64().unwrap() as i8, false))
            .collect(),
        ticks_per_beat: input["tpb"].as_f64().unwrap_or(480.0),
        is_smpte: input["smpte"].as_bool().unwrap_or(false),
    }
}

fn tempo_cases() -> Vec<Value> {
    let all = json!([true, true, true]);
    vec![
        json!({"case": "empty", "flags": all, "fallback": [128.0, 4, 4]}),
        json!({"case": "tempo_at_zero", "tempo": [[0, 500000.0]], "flags": all,
               "fallback": [128.0, 4, 4]}),
        json!({"case": "merged_at_tick", "tempo": [[0, 500000.0], [480, 600000.0]],
               "ts": [[960, 6, 8]], "key": [[960, 2]], "flags": all,
               "fallback": [128.0, 3, 8]}),
        json!({"case": "bad_tempos", "tempo": [[0, 0.0], [100, -5.0], [200, 10000.0],
               [300, 1e8], [400, 1e300]], "flags": all, "fallback": [128.0, 4, 4]}),
        json!({"case": "meters", "ts": [[0, 0, 3], [480, 64, 64], [960, 5, 1], [1440, 7, 32],
               [1920, 9, 16], [2400, 2, 2]], "flags": all, "fallback": [128.0, 4, 4]}),
        json!({"case": "keys", "key": [[0, -7], [10, -6], [20, -5], [30, -4], [40, -3],
               [50, -2], [60, -1], [70, 0], [80, 1], [90, 2], [100, 3], [110, 4], [120, 5],
               [130, 6], [140, 7], [150, 8], [160, -8]], "flags": all,
               "fallback": [128.0, 4, 4]}),
        json!({"case": "late_first_event", "tempo": [[960, 400000.0]], "flags": all,
               "fallback": [2000.0, 0, 12]}),
        json!({"case": "late_first_event_low", "ts": [[480, 3, 4]], "flags": all,
               "fallback": [1.0, 40, 2]}),
        json!({"case": "sub_microsecond", "tpb": 1e9, "tempo": [[0, 500000.0], [1, 400000.0],
               [5000, 300000.0]], "ts": [[2, 2, 4]], "flags": all,
               "fallback": [128.0, 4, 4]}),
        json!({"case": "same_tick_twice", "tempo": [[0, 500000.0], [0, 250000.0]],
               "ts": [[0, 3, 4], [0, 5, 8]], "key": [[0, 1], [0, 3], [0, 9]], "flags": all,
               "fallback": [128.0, 4, 4]}),
        // A tempo change under a microsecond after a key merges into the key's point.
        json!({"case": "key_then_close_tempo", "tpb": 960000, "tempo": [[1, 400000.0]],
               "key": [[0, 3]], "flags": all, "fallback": [128.0, 4, 4]}),
        json!({"case": "carry_forward", "tempo": [[0, 500000.0], [1920, 750000.0]],
               "ts": [[960, 7, 8]], "key": [[480, -2], [2880, 4]], "flags": all,
               "fallback": [90.0, 6, 16]}),
        json!({"case": "tempo_off", "tempo": [[0, 500000.0], [960, 600000.0]],
               "ts": [[960, 3, 4]], "key": [[480, 1]], "flags": [false, true, true],
               "fallback": [128.0, 4, 4]}),
        json!({"case": "meter_off", "tempo": [[0, 500000.0], [960, 600000.0]],
               "ts": [[960, 3, 4]], "key": [[480, 1]], "flags": [true, false, true],
               "fallback": [128.0, 4, 4]}),
        json!({"case": "key_off", "tempo": [[0, 500000.0], [960, 600000.0]],
               "ts": [[960, 3, 4]], "key": [[480, 1]], "flags": [true, true, false],
               "fallback": [128.0, 4, 4]}),
        json!({"case": "all_off", "tempo": [[0, 500000.0]], "ts": [[0, 3, 4]],
               "key": [[0, 1]], "flags": [false, false, false], "fallback": [128.0, 4, 4]}),
        json!({"case": "smpte", "smpte": true, "tpb": 1000.0, "tempo": [[500, 500000.0]],
               "ts": [[1500, 3, 4]], "flags": all, "fallback": [100.0, 4, 4]}),
        json!({"case": "key_only_late", "key": [[960, -3]], "flags": [false, false, true],
               "fallback": [128.0, 4, 4]}),
    ]
}

fn note(start: f64, end: f64, pitch: f32) -> MidiNoteEvent {
    MidiNoteEvent {
        start_sec: start,
        end_sec: end,
        note: pitch,
        velocity: 100,
        channel: 0,
        muted: false,
        release_velocity: 0,
    }
}

fn group_cases() -> Vec<(&'static str, Vec<MidiNoteEvent>)> {
    vec![
        ("empty", vec![]),
        (
            "sequential",
            vec![note(0.0, 1.0, 60.0), note(1.0, 2.0, 62.0)],
        ),
        (
            "chord",
            vec![
                note(0.0, 1.0, 60.0),
                note(0.0, 1.0, 67.0),
                note(0.0, 1.0, 64.0),
            ],
        ),
        (
            "touching_within_epsilon",
            vec![note(0.0, 1.0, 60.0), note(1.0 - 5e-10, 2.0, 62.0)],
        ),
        (
            "barely_overlapping",
            vec![note(0.0, 1.0, 60.0), note(1.0 - 2e-9, 2.0, 62.0)],
        ),
        (
            "long_note_holds_group",
            vec![
                note(0.0, 4.0, 72.0),
                note(0.5, 1.0, 60.0),
                note(1.0, 1.5, 62.0),
                note(2.0, 3.0, 64.0),
                note(3.0, 5.0, 66.0),
                note(4.0, 4.5, 67.0),
            ],
        ),
        (
            "end_before_start_of_group",
            vec![
                note(0.0, 3.0, 50.0),
                note(1.0, 2.0, 70.0),
                note(2.5, 2.6, 71.0),
                note(3.0, 3.5, 40.0),
            ],
        ),
        (
            "unsorted",
            vec![
                note(2.0, 3.0, 60.0),
                note(0.0, 2.5, 65.0),
                note(1.0, 1.5, 65.0),
                note(0.0, 0.5, 70.0),
            ],
        ),
    ]
}

#[test]
fn midi_clip_import_helpers_match_fixture() {
    let tempo: Vec<Value> = tempo_cases()
        .into_iter()
        .map(|input| {
            let flags = &input["flags"];
            let fallback = &input["fallback"];
            let points = build_tempo_map_points_from_midi(
                &parse_result(&input),
                flags[0].as_bool().unwrap(),
                flags[1].as_bool().unwrap(),
                flags[2].as_bool().unwrap(),
                fallback[0].as_f64().unwrap(),
                fallback[1].as_u64().unwrap() as u32,
                fallback[2].as_u64().unwrap() as u32,
            );
            json!({"input": input, "points": points})
        })
        .collect();
    let groups: Vec<Value> = group_cases()
        .into_iter()
        .map(|(case, notes)| {
            let groups = split_notes_into_non_overlapping_groups(&notes);
            json!({"case": case, "notes": notes, "groups": groups})
        })
        .collect();
    check_fixture(
        "midi-clip-import.json",
        &json!({"tempo": tempo, "groups": groups}),
    );
}
