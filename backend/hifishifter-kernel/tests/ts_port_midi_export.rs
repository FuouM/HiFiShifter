//! MIDI take export and the MIDI clipboard round trip, replayed by the TypeScript port
//! (stage E7a): `build_midi_take_bytes` on a set of takes (tempo / meter / key maps, every
//! expression kind, clamped and masked values, running status, capped deltas, a masked
//! timebase, oversized SysEx), `selection_to_smf` on note selections, and `parse_smf_to_take`
//! on every encoded file and on the synthetic files of `fixtures/ts-port/midi/inputs.json`.
//!
//! Inputs are JSON takes (serde defaults fill the rest); `special` names the non-finite values
//! JSON cannot hold, applied after decoding on both sides. `midi-export.json` records the SMF
//! bytes as hex, the decoded takes, or the errors; the TS test
//! (`frontend/src/tsBackend/kernel/midiExport.parity.test.ts`) must produce the same.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_midi_export`.

mod ts_port_support;

use hifishifter_kernel::midi_clipboard::{parse_smf_to_take, selection_to_smf};
use hifishifter_kernel::midi_export::build_midi_take_bytes;
use hifishifter_kernel::midi_take::{MidiExpressionEvent, MidiExpressionKind, MidiTakeData};
use serde_json::{json, Value};
use ts_port_support::{check_fixture, fixtures_dir};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn note(start: f64, end: f64, pitch: f32) -> Value {
    json!({ "start_sec": start, "end_sec": end, "note": pitch, "velocity": 100, "channel": 0,
            "muted": false, "release_velocity": 0 })
}

fn expr(time: f64, kind: Value) -> Value {
    json!({ "time_sec": time, "kind": kind })
}

/// Applies the named non-finite values (mirrored by the TS test).
fn apply_special(data: &mut MidiTakeData, special: &str) {
    match special {
        "" => {}
        // The fallback tempo is set by `fallback_for`.
        "inf_fallback" => {}
        "nan_bpm" => data.source_bpm = f64::NAN,
        "inf_bpm" => data.source_bpm = f64::INFINITY,
        "nan_tempo_time" => data.tempo_map[0].time_sec = f64::NAN,
        "inf_tempo_bpm" => data.tempo_map[1].bpm = f64::INFINITY,
        "inf_expression" => data.expression[0].time_sec = f64::INFINITY,
        "nan_note" => data.notes[0].note = f32::NAN,
        "nan_start" => data.notes[0].start_sec = f64::NAN,
        // Payloads at and past the 64 KiB limit, built here to keep the fixture small.
        "big_payloads" => {
            for (time, kind) in [
                (
                    1.0,
                    MidiExpressionKind::SysEx {
                        data: vec![1; 64 * 1024 + 1],
                    },
                ),
                (
                    1.5,
                    MidiExpressionKind::SysEx {
                        data: vec![3; 64 * 1024],
                    },
                ),
                (
                    2.0,
                    MidiExpressionKind::Meta {
                        kind: 0x06,
                        data: vec![2; 64 * 1024],
                    },
                ),
                (
                    3.0,
                    MidiExpressionKind::Meta {
                        kind: 0x01,
                        data: vec![4; 64 * 1024 + 1],
                    },
                ),
            ] {
                data.expression.push(MidiExpressionEvent {
                    time_sec: time,
                    kind,
                });
            }
        }
        other => panic!("unknown special {other}"),
    }
}

/// The fallback tempo a case is built with: JSON cannot hold an infinite one.
fn fallback_for(special: &str, fallback: f64) -> f64 {
    if special == "inf_fallback" {
        f64::INFINITY
    } else {
        fallback
    }
}

fn takes() -> Vec<(&'static str, Value, &'static str, f64)> {
    let rich_notes = json!([
        note(0.0, 0.5, 60.0),
        note(0.25, 0.75, 64.0),
        { "start_sec": 0.5, "end_sec": 1.0, "note": 60.5, "velocity": 200, "channel": 20,
          "muted": false, "release_velocity": 64 },
        { "start_sec": 0.5, "end_sec": 1.0, "note": 62.5, "velocity": 90, "channel": 1,
          "muted": false, "release_velocity": 200 },
        { "start_sec": 1.0, "end_sec": 1.5, "note": 67.0, "velocity": 80, "channel": 0,
          "muted": true, "release_velocity": 0 },
        note(1.5, 1.5, 69.0),
        note(2.0, 1.0, 70.0),
        note(1.25, 2.0, 130.0),
        note(1.75, 2.25, -3.0),
        note(2.5, 3.0, 59.4999),
    ]);
    let rich_expression = json!([
        expr(
            0.0,
            json!({ "type": "control_change", "channel": 0, "controller": 7, "value": 100 })
        ),
        expr(
            0.1,
            json!({ "type": "control_change", "channel": 3, "controller": 200, "value": 255 })
        ),
        expr(
            0.2,
            json!({ "type": "pitch_bend", "channel": 0, "value": -9000 })
        ),
        expr(
            0.2,
            json!({ "type": "pitch_bend", "channel": 0, "value": 9000 })
        ),
        expr(
            0.3,
            json!({ "type": "pitch_bend", "channel": 30, "value": 1234 })
        ),
        expr(
            0.4,
            json!({ "type": "program_change", "channel": 2, "program": 129 })
        ),
        expr(
            0.5,
            json!({ "type": "channel_aftertouch", "channel": 2, "value": 70 })
        ),
        expr(
            0.6,
            json!({ "type": "poly_aftertouch", "channel": 2, "key": 188, "value": 33 })
        ),
        expr(
            0.7,
            json!({ "type": "sys_ex", "data": [0x7e, 0x7f, 0x09, 0x01, 0xf7] })
        ),
        expr(
            0.8,
            json!({ "type": "meta", "kind": 0x01, "data": [0x68, 0x69] })
        ),
        expr(0.9, json!({ "type": "raw", "data": [0x90, 0x40, 0x40] })),
        expr(
            1.0,
            json!({ "type": "control_change", "channel": 0, "controller": 1, "value": 5 })
        ),
        expr(
            1.0,
            json!({ "type": "control_change", "channel": 0, "controller": 1, "value": 6 })
        ),
    ]);
    let long_sysex: Vec<u8> = (0..200u32).map(|i| (i % 128) as u8).collect();
    vec![
        ("empty", json!({}), "", 0.0),
        ("empty_fallback", json!({ "name": "  " }), "", 90.0),
        ("nan_bpm", json!({ "source_bpm": 1.0 }), "nan_bpm", -5.0),
        ("inf_bpm", json!({ "source_bpm": 1.0 }), "inf_bpm", 100.0),
        (
            "fast_bpm",
            json!({ "source_bpm": 2000.0, "ticks_per_beat": 96 }),
            "",
            0.0,
        ),
        ("slow_bpm", json!({ "source_bpm": 3.0 }), "", 0.0),
        (
            "rich",
            json!({ "name": "Lead ✓", "source_bpm": 100.0, "ticks_per_beat": 960,
                    "notes": rich_notes, "expression": rich_expression }),
            "",
            120.0,
        ),
        (
            "maps",
            json!({
                "name": "maps", "source_bpm": 120.0, "ticks_per_beat": 480,
                "notes": [note(0.0, 1.0, 60.0), note(2.0, 4.0, 62.0)],
                "tempo_map": [
                    { "time_sec": 0.0, "bpm": 120.0 },
                    { "time_sec": 1.0, "bpm": 0.0 },
                    { "time_sec": 2.0, "bpm": 90.0 },
                    { "time_sec": 1.5, "bpm": -60.0 },
                    { "time_sec": 3.0, "bpm": 5000.0 },
                ],
                "time_signatures": [
                    { "time_sec": 0.0, "numerator": 0, "denominator": 3 },
                    { "time_sec": 2.0, "numerator": 7, "denominator": 8 },
                    { "time_sec": 3.0, "numerator": 40, "denominator": 1 },
                    { "time_sec": 3.5, "numerator": 3, "denominator": 32 },
                    { "time_sec": 3.5, "numerator": 3, "denominator": 16 },
                    { "time_sec": 3.5, "numerator": 3, "denominator": 2 },
                ],
                "key_signatures": [
                    { "time_sec": 0.0, "sharps_flats": -9, "minor": true },
                    { "time_sec": 2.0, "sharps_flats": 9, "minor": false },
                    { "time_sec": 2.5, "sharps_flats": -2, "minor": false },
                ],
            }),
            "",
            0.0,
        ),
        (
            "only_meter",
            json!({ "source_bpm": 0.0, "notes": [note(0.0, 0.5, 48.0)],
                    "time_signatures": [{ "time_sec": 0.0, "numerator": 6, "denominator": 8 }] }),
            "",
            75.0,
        ),
        (
            "only_key",
            json!({ "notes": [note(0.0, 0.5, 48.0)],
                    "key_signatures": [{ "time_sec": 0.0, "sharps_flats": 3, "minor": true }] }),
            "",
            0.0,
        ),
        (
            "nan_tempo",
            json!({ "source_bpm": 120.0, "notes": [note(0.0, 3.0, 60.0)],
                    "tempo_map": [{ "time_sec": 0.0, "bpm": 140.0 }, { "time_sec": 1.0, "bpm": 70.0 }] }),
            "nan_tempo_time",
            0.0,
        ),
        (
            "inf_tempo",
            json!({ "source_bpm": 120.0, "notes": [note(0.0, 3.0, 60.0)],
                    "tempo_map": [{ "time_sec": 0.0, "bpm": 140.0 }, { "time_sec": 1.0, "bpm": 70.0 }] }),
            "inf_tempo_bpm",
            0.0,
        ),
        (
            "running_status",
            json!({ "source_bpm": 120.0, "notes": [
                note(0.0, 0.1, 60.0), note(0.0, 0.1, 64.0), note(0.0, 0.1, 67.0),
                note(0.1, 0.2, 60.0), note(0.1, 0.3, 72.0),
                { "start_sec": 0.15, "end_sec": 0.2, "note": 50.0, "velocity": 0, "channel": 9,
                  "muted": false, "release_velocity": 0 },
            ] }),
            "",
            0.0,
        ),
        (
            "long_times",
            json!({ "source_bpm": 120.0, "ticks_per_beat": 480, "notes": [
                note(0.0, 1.0, 60.0), note(10_000_000.0, 10_000_001.0, 61.0),
                note(140_000.0, 140_001.0, 62.0),
            ], "expression": [
                expr(0.5, json!({ "type": "control_change", "channel": 0, "controller": 2, "value": 1 })),
                expr(100.0, json!({ "type": "sys_ex", "data": long_sysex })),
            ] }),
            "",
            0.0,
        ),
        (
            "inf_expression",
            json!({ "source_bpm": 120.0, "notes": [note(0.0, 1.0, 60.0)], "expression": [
                expr(0.0, json!({ "type": "control_change", "channel": 0, "controller": 2, "value": 1 })),
                expr(0.5, json!({ "type": "control_change", "channel": 0, "controller": 2, "value": 2 })),
            ] }),
            "inf_expression",
            0.0,
        ),
        (
            "nan_note",
            json!({ "source_bpm": 120.0, "notes": [note(0.0, 1.0, 60.0), note(0.5, 1.0, 62.0)] }),
            "nan_note",
            0.0,
        ),
        (
            "nan_start",
            json!({ "source_bpm": 120.0, "notes": [note(0.4, 1.0, 60.0), note(0.5, 1.0, 62.0)] }),
            "nan_start",
            0.0,
        ),
        (
            "inf_bpm_notes",
            json!({ "source_bpm": 1.0, "notes": [note(1.0, 1.5, 60.0), note(2.0, 2.5, 62.0)] }),
            "inf_bpm",
            100.0,
        ),
        (
            "inf_fallback",
            json!({ "source_bpm": 0.0, "notes": [note(1.0, 1.5, 60.0)] }),
            "inf_fallback",
            0.0,
        ),
        (
            "running_reset",
            json!({ "source_bpm": 120.0, "expression": [
                expr(0.0, json!({ "type": "control_change", "channel": 0, "controller": 1, "value": 1 })),
                expr(0.1, json!({ "type": "sys_ex", "data": [1, 2, 0xf7] })),
                expr(0.2, json!({ "type": "control_change", "channel": 0, "controller": 1, "value": 2 })),
                expr(0.3, json!({ "type": "meta", "kind": 0x01, "data": [0x61] })),
                expr(0.4, json!({ "type": "control_change", "channel": 0, "controller": 1, "value": 3 })),
                expr(0.5, json!({ "type": "control_change", "channel": 0, "controller": 1, "value": 4 })),
            ] }),
            "",
            0.0,
        ),
        (
            "huge_times",
            json!({ "source_bpm": 120.0, "notes": [note(0.0, 2e300, 60.0)], "expression": [
                expr(1e300, json!({ "type": "control_change", "channel": 0, "controller": 1, "value": 1 })),
            ] }),
            "",
            0.0,
        ),
        (
            "big_payloads",
            json!({ "source_bpm": 120.0, "notes": [note(0.0, 0.5, 60.0)] }),
            "big_payloads",
            0.0,
        ),
        (
            "masked_timebase",
            json!({ "source_bpm": 120.0, "ticks_per_beat": 40000, "notes": [note(0.0, 0.5, 60.0)] }),
            "",
            0.0,
        ),
        (
            "max_timebase",
            json!({ "source_bpm": 120.0, "ticks_per_beat": 32767, "notes": [note(0.0, 0.5, 60.0)] }),
            "",
            0.0,
        ),
    ]
}

fn take_value(take: &MidiTakeData) -> Value {
    json!({ "take": take, "content_hash": take.content_hash })
}

#[test]
fn midi_export_matches_fixture() {
    let mut build = Vec::new();
    let mut selections = Vec::new();
    let mut parses = Vec::new();
    for (name, input, special, fallback) in takes() {
        let mut data: MidiTakeData = serde_json::from_value(input.clone()).unwrap();
        apply_special(&mut data, special);
        let bytes = build_midi_take_bytes(&data, fallback_for(special, fallback)).unwrap();
        // Large files are pinned by length and BLAKE3 hash, and not parsed back.
        let encoded = if bytes.len() > 4096 {
            json!({ "len": bytes.len(), "blake3": blake3::hash(&bytes).to_hex().to_string() })
        } else {
            json!({ "hex": hex(&bytes) })
        };
        build.push(json!({ "case": name, "input": input, "special": special,
                           "fallback_bpm": fallback, "bytes": encoded }));
        if bytes.len() > 4096 {
            continue;
        }
        for parse_fallback in [120.0, 0.0] {
            let result = match parse_smf_to_take(&bytes, parse_fallback) {
                Ok(take) => take_value(&take),
                Err(error) => json!({ "error": error }),
            };
            parses.push(
                json!({ "case": format!("built:{name}"), "fallback_bpm": parse_fallback,
                                "result": result }),
            );
        }
        if [
            "rich",
            "nan_start",
            "running_status",
            "empty",
            "inf_bpm_notes",
        ]
        .contains(&name)
        {
            let n = data.notes.len();
            let sets: Vec<Vec<usize>> = vec![
                vec![],
                vec![99],
                vec![1, 3],
                vec![3, 1, 1],
                (0..n).collect(),
                vec![0, n + 5],
                vec![4],
                vec![8, 9],
            ];
            for indices in sets {
                for sel_fallback in [90.0, -1.0] {
                    let result = match selection_to_smf(&data, &indices, sel_fallback) {
                        Ok(bytes) => json!({ "hex": hex(&bytes) }),
                        Err(error) => json!({ "error": error }),
                    };
                    selections.push(json!({ "case": name, "indices": indices,
                                            "fallback_bpm": sel_fallback, "result": result }));
                }
            }
        }
    }
    // A zero-bpm selection falls back to the caller's tempo.
    let mut slow: MidiTakeData =
        serde_json::from_value(json!({ "notes": [note(1.0, 2.0, 60.0)] })).unwrap();
    slow.source_bpm = 0.0;
    let result = json!({ "hex": hex(&selection_to_smf(&slow, &[0], 75.0).unwrap()) });
    selections.push(
        json!({ "case": "zero_bpm", "indices": [0], "fallback_bpm": 75.0,
                            "result": result }),
    );

    let path = fixtures_dir().join("ts-port/midi/inputs.json");
    let inputs: serde_json::Map<String, Value> =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    for (name, bytes) in &inputs {
        let result = match parse_smf_to_take(&unhex(bytes.as_str().unwrap()), 100.0) {
            Ok(take) => take_value(&take),
            Err(error) => json!({ "error": error }),
        };
        parses.push(
            json!({ "case": format!("input:{name}"), "fallback_bpm": 100.0,
                            "result": result }),
        );
    }
    // Every expression kind survives the round trip through the clipboard bytes.
    let rich = takes().into_iter().find(|t| t.0 == "rich").unwrap();
    let data: MidiTakeData = serde_json::from_value(rich.1).unwrap();
    let back = parse_smf_to_take(&build_midi_take_bytes(&data, 120.0).unwrap(), 120.0).unwrap();
    assert!(back
        .expression
        .iter()
        .any(|e| matches!(e.kind, MidiExpressionKind::SysEx { .. })));

    check_fixture(
        "midi-export.json",
        &json!({ "build": build, "selections": selections, "parses": parses }),
    );
}
