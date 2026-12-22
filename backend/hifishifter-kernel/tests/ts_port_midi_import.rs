//! Standard MIDI file parsing, replayed by the TypeScript port (stage E4b): `parse_midi_bytes`
//! on the synthetic files of `fixtures/ts-port/midi/inputs.json` (written by `make_inputs.py`:
//! tempo / meter / key maps, pitch-bend splits, RPN bend ranges, running status, SysEx and
//! escapes, SMPTE timing, an RMID wrapper, truncated and malformed data, header errors).
//!
//! Every case records the whole parse result, or its error, in `midi-import.json`; the TS test
//! (`frontend/src/tsBackend/kernel/midiImport.parity.test.ts`) must produce the same.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_midi_import`.

mod ts_port_support;

use hifishifter_kernel::midi_import::parse_midi_bytes;
use serde_json::{json, Value};
use ts_port_support::{check_fixture, fixtures_dir};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn midi_import_matches_fixture() {
    let path = fixtures_dir().join("ts-port/midi/inputs.json");
    let inputs: serde_json::Map<String, Value> =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut cases = Vec::new();
    for (name, bytes) in &inputs {
        let fallbacks: &[Option<f64>] = if name == "no_tempo" {
            &[None, Some(90.0), Some(-1.0)]
        } else {
            &[None]
        };
        for &fallback in fallbacks {
            let result = match parse_midi_bytes(&hex(bytes.as_str().unwrap()), fallback) {
                Ok(r) => json!({
                    "tracks": r.tracks,
                    "track_notes": r.track_notes,
                    "track_data": r.track_data,
                    "initial_bpm": r.initial_bpm,
                    "has_tempo": r.has_tempo,
                    "tempo_events": r.tempo_events,
                    "time_signature_events": r.time_signature_events,
                    "key_signature_events": r.key_signature_events,
                    "ticks_per_beat": r.ticks_per_beat,
                    "is_smpte": r.is_smpte,
                }),
                Err(error) => json!({ "error": error }),
            };
            cases.push(json!({ "case": name, "fallback_bpm": fallback, "result": result }));
        }
    }
    check_fixture("midi-import.json", &Value::Array(cases));
}
