//! Pitch-curve MIDI export, replayed by the TypeScript port (stage G6b): `export_pitch_to_midi`
//! (the conductor track from the tempo map or the request's fallbacks, one track per entry with
//! notes split by span and stable semitones, pitch bends, sub-track cent and degree offsets,
//! name-only tracks for unreadable entries, the clip fallback for pitch-reference clips and the
//! `no_pitch_data` refusal) on the seed timeline after scripted pitch, tempo-map and track edits.
//!
//! Audio clips' FCPE fallback (`compute_clip_pitch_midi`) is stage F: without models it fails
//! here and the entry falls back to the track's curve, as the TS session does without its
//! `clipExportPitch` hook. The TS test is
//! `frontend/src/tsBackend/session/pitchMidiExportCommands.parity.test.ts`.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_pitch_midi_export` from `backend/hifishifter-kernel`.

mod ts_port_support;

use base64::Engine as _;
use hifishifter_kernel::midi_export::{export_pitch_to_midi, MidiExportRequest};
use hifishifter_kernel::midi_import::MidiNoteEvent;
use hifishifter_kernel::state::{TempoPointData, TimelineState};
use serde_json::{json, Value};
use ts_port_support::{check_fixture, fixtures_dir, seed, Names};

/// `[[count, value], ...]` expanded.
fn runs(v: &Value) -> Vec<f32> {
    v.as_array()
        .unwrap()
        .iter()
        .flat_map(|run| {
            let count = run[0].as_u64().unwrap() as usize;
            std::iter::repeat_n(run[1].as_f64().unwrap() as f32, count)
        })
        .collect()
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "pitch" => {
            let root = names.id(op["root"].as_str().unwrap());
            tl.ensure_params_for_root(&root);
            let entry = tl.params_by_root_track.get_mut(&root).unwrap();
            let field = op["field"].as_str().unwrap();
            let target = match field {
                "pitch_edit" => &mut entry.pitch_edit,
                "pitch_orig" => &mut entry.pitch_orig,
                key => entry
                    .extra_curves
                    .entry(key.replace("{vox}", &names.id("track_vox")))
                    .or_default(),
            };
            let first = op["first"].as_u64().unwrap() as usize;
            let values = runs(&op["runs"]);
            if target.len() < first + values.len() {
                target.resize(first + values.len(), 0.0);
            }
            target[first..first + values.len()].copy_from_slice(&values);
            Value::Null
        }
        "frame_period" => {
            let root = names.id(op["root"].as_str().unwrap());
            tl.ensure_params_for_root(&root);
            tl.params_by_root_track
                .get_mut(&root)
                .unwrap()
                .frame_period_ms = op["ms"].as_f64().unwrap();
            Value::Null
        }
        "geom" => {
            let clip_id = names.id(op["clip"].as_str().unwrap());
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            for (key, v) in op["set"].as_object().unwrap() {
                match key.as_str() {
                    "playback_rate" => clip.set_playback_rate(v.as_f64().unwrap() as f32),
                    "reversed" => clip.set_reversed(v.as_bool().unwrap()),
                    "loop_enabled" => clip.set_loop_enabled(v.as_bool().unwrap()),
                    "source_start_sec" => clip.set_source_start_sec(v.as_f64().unwrap()),
                    "source_end_sec" => clip.set_source_end_sec(v.as_f64().unwrap()),
                    "length_sec" => clip.length_sec = v.as_f64().unwrap(),
                    "loop_period_sec" => clip.loop_period_sec = v.as_f64(),
                    "duration_sec" => clip.set_duration_sec(v.as_f64()),
                    other => panic!("unknown field {other}"),
                }
            }
            clip.sync_take_from_flat();
            Value::Null
        }
        "ref_notes" => {
            let clip_id = names.id(op["clip"].as_str().unwrap());
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            let notes = op["notes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| MidiNoteEvent {
                    start_sec: n[0].as_f64().unwrap(),
                    end_sec: n[1].as_f64().unwrap(),
                    note: n[2].as_f64().unwrap() as f32,
                    velocity: 100,
                    channel: 0,
                    muted: false,
                    release_velocity: 0,
                })
                .collect();
            clip.set_pitch_reference_notes(notes, op["fill_gaps"].as_bool().unwrap());
            Value::Null
        }
        "clear" => {
            let root = names.id(op["root"].as_str().unwrap());
            tl.ensure_params_for_root(&root);
            let entry = tl.params_by_root_track.get_mut(&root).unwrap();
            entry.pitch_edit.clear();
            entry.pitch_orig.clear();
            Value::Null
        }
        "compose" => {
            let track = names.id(op["track"].as_str().unwrap());
            let t = tl.tracks.iter_mut().find(|t| t.id == track).unwrap();
            t.compose_enabled = op["enabled"].as_bool().unwrap();
            Value::Null
        }
        "tempo" => {
            tl.tempo_map =
                serde_json::from_value::<Option<Vec<TempoPointData>>>(op["map"].clone()).unwrap();
            Value::Null
        }
        "export" => {
            let path = fixtures_dir().join("ts-port/pitch-midi/files/out.mid");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let _ = std::fs::remove_file(&path);
            let mut request = op["request"].clone();
            request["outputPath"] = json!(path.to_string_lossy());
            for entry in request["tracks"].as_array_mut().unwrap() {
                for key in ["trackId", "rootTrackId", "clipId"] {
                    if let Some(name) = entry.get(key).and_then(Value::as_str) {
                        entry[key] = json!(names.id(name));
                    }
                }
            }
            let request: MidiExportRequest = serde_json::from_value(request).unwrap();
            let reply = export_pitch_to_midi(tl, request);
            let bytes = std::fs::read(&path)
                .ok()
                .map(|b| base64::engine::general_purpose::STANDARD.encode(b));
            json!({ "reply": reply, "smf": bytes })
        }
        other => panic!("unknown op {other}"),
    }
}

fn entry(track: &str, root: &str, name: &str, start: f64, end: f64) -> Value {
    json!({"trackId": track, "rootTrackId": root, "name": name, "startSec": start,
           "endSec": end})
}

fn clip_entry(track: &str, root: &str, name: &str, start: f64, end: f64, clip: &str) -> Value {
    let mut e = entry(track, root, name, start, end);
    e["clipId"] = json!(clip);
    e
}

fn request(tracks: Vec<Value>, bpm: f64, beats: u32, scale: &str) -> Value {
    json!({"outputPath": "", "tracks": tracks, "bpm": bpm, "beatsPerBar": beats,
           "baseScale": scale, "projectScaleNotes": [0, 2, 4, 5, 7, 9, 11]})
}

fn script() -> Vec<Value> {
    let bus = |s: f64, e: f64| entry("track_bus", "track_bus", "Bus", s, e);
    vec![
        json!({"op": "tempo", "map": null}),
        // Nothing to export.
        json!({"op": "export", "request": request(vec![], 120.0, 4, "C")}),
        json!({"op": "export", "request": request(vec![bus(0.0, 2.0)], 120.0, 4, "C")}),
        // A line: stable notes, a glide within a semitone, a jump, vibrato, a short blip.
        json!({"op": "pitch", "root": "track_bus", "field": "pitch_edit", "first": 20,
               "runs": [[30, 60.0], [10, 60.3], [10, 60.6], [25, 62.0], [4, 0.0],
                        [6, 64.0], [3, 0.0], [12, 65.04], [12, 64.96], [12, 65.08],
                        [20, 67.0], [20, 67.02], [5, 0.0], [40, 69.5]]}),
        json!({"op": "pitch", "root": "track_bus", "field": "pitch_orig", "first": 0,
               "runs": [[20, 57.0], [300, 58.25]]}),
        json!({"op": "export", "request": request(vec![bus(0.0, 2.0)], 132.5, 3, "F#m")}),
        // Sub-track offsets, an empty range, a missing root, a name that is not ASCII.
        json!({"op": "pitch", "root": "track_bus", "field": "child_pitch_offset_cents@{vox}",
               "first": 40, "runs": [[60, 35.0]]}),
        json!({"op": "pitch", "root": "track_bus", "field": "child_pitch_offset_degrees@{vox}",
               "first": 120, "runs": [[80, 2.0], [40, -1.5]]}),
        json!({"op": "export", "request": request(vec![
            entry("track_vox", "track_bus", "Vox 声", 0.1, 1.9),
            bus(1.0, 1.0),
            entry("track_orphan", "track_gone", "Orphan", 0.0, 1.0),
            bus(0.5, 1.75),
        ], 90.0, 7, "Ebm")}),
        // A tempo map: tempo, meter and key changes, a point following the project scale.
        json!({"op": "tempo", "map": [
            {"id": "t0", "positionSec": 0.0, "bpm": 100.0, "numerator": 6, "denominator": 8},
            {"id": "t1", "positionSec": 0.5, "bpm": 100.0, "scale": {"key": "Bb"}},
            {"id": "t2", "positionSec": 0.9, "bpm": 150.0, "numerator": 6, "denominator": 8},
            {"id": "t3", "positionSec": 1.2, "bpm": 150.0, "numerator": 5, "denominator": 3},
            {"id": "t4", "positionSec": 1.4, "bpm": 75.25, "scale": {"key": "G#m"}},
            {"id": "t5", "positionSec": 1.6, "bpm": 75.25, "scale": {"notes": [0, 3, 7]}}]}),
        json!({"op": "export", "request": request(vec![
            entry("track_vox", "track_bus", "Vox", 0.0, 2.0)], 120.0, 4, "A")}),
        json!({"op": "tempo", "map": [
            {"id": "t0", "positionSec": 0.0, "bpm": 2000.0, "scale": {"key": "Db"}}]}),
        json!({"op": "export", "request": request(vec![bus(0.0, 2.0)], 120.0, 4, "nonsense")}),
        json!({"op": "tempo", "map": null}),
        // Clip fallbacks: pitch-reference notes (gap filling, a MIDI take) and an audio clip
        // whose analysis is unavailable (the track's curve is used).
        json!({"op": "export", "request": request(vec![
            clip_entry("track_ref", "track_ref", "Ref", 0.0, 4.0, "clip_ref"),
            clip_entry("track_ref", "track_ref", "Bend", 4.0, 6.0, "clip_bend"),
            clip_entry("track_vox", "track_bus", "Audio", 1.0, 2.0, "clip_audio"),
            clip_entry("track_ref", "track_ref", "Gone", 0.0, 1.0, "no_such")], 120.0, 4, "C")}),
        // Compose on with pitch on the track: the track's curve wins over the clip.
        json!({"op": "compose", "track": "track_bus", "enabled": true}),
        json!({"op": "frame_period", "root": "track_bus", "ms": 10.0}),
        json!({"op": "export", "request": request(vec![
            clip_entry("track_vox", "track_bus", "Composed", 0.0, 3.0, "clip_audio")], 120.0, 4, "C")}),
        // Near-stable pitch (10.4 cents off) does not split; a flat note 3 cents sharp bends;
        // a note above 127 clamps its key and its bend; a noisy stretch through the smoothing.
        json!({"op": "clear", "root": "track_ref"}),
        json!({"op": "pitch", "root": "track_ref", "field": "pitch_edit", "first": 0,
               "runs": [[20, 70.0], [20, 70.896], [5, 0.0], [30, 72.03], [5, 0.0],
                        [30, 130.0]]}),
        json!({"op": "pitch", "root": "track_ref", "field": "pitch_edit", "first": 120,
               "runs": noisy()}),
        json!({"op": "pitch", "root": "track_ref", "field": "pitch_edit", "first": 330,
               "runs": dyadic()}),
        // Neighbour triples whose f32 mean differs from the f64 one in the last bit, enough to
        // move a pitch bend.
        json!({"op": "pitch", "root": "track_ref", "field": "pitch_edit", "first": 540,
               "runs": [[20, 61.2], [1, 61.24141311645508], [1, 61.168582916259766],
                        [1, 61.041534423828125], [10, 61.2], [1, 61.13425064086914],
                        [1, 61.28083419799805], [1, 61.37555694580078], [20, 61.2]]}),
        json!({"op": "export", "request": request(vec![
            entry("track_ref", "track_ref", "Smooth", 2.7, 3.0),
            entry("track_ref", "track_ref", "Dyadic", 1.65, 2.6),
            entry("track_ref", "track_ref", "Near", 0.0, 0.225),
            entry("track_ref", "track_ref", "Flat", 0.225, 0.4),
            entry("track_ref", "track_ref", "High", 0.4, 0.6),
            entry("track_ref", "track_ref", "Noisy", 0.6, 1.6)], 120.0, 4, "C")}),
        // A 1/32 meter.
        json!({"op": "tempo", "map": [
            {"id": "t0", "positionSec": 0.0, "bpm": 120.0, "numerator": 7, "denominator": 32},
            {"id": "t1", "positionSec": 0.3, "bpm": 120.0, "numerator": 3, "denominator": 16},
            {"id": "t2", "positionSec": 0.6, "bpm": 120.0, "numerator": 3, "denominator": 1}]}),
        json!({"op": "export", "request": request(vec![
            entry("track_ref", "track_ref", "Meter", 0.0, 0.4)], 120.0, 4, "C")}),
        json!({"op": "tempo", "map": null}),
        // Pitch-reference clips: gaps filled, reversed, looped; Compose on a root without
        // pitch still reads the clip.
        json!({"op": "ref_notes", "clip": "clip_ref", "fill_gaps": true,
               "notes": [[0.0, 0.5, 60.0], [1.0, 1.5, 64.0], [2.25, 3.0, 67.0]]}),
        json!({"op": "ref_notes", "clip": "clip_bend", "fill_gaps": false,
               "notes": [[0.1, 0.4, 70.0], [0.6, 1.1, 71.5]]}),
        json!({"op": "geom", "clip": "clip_ref", "set": {"reversed": true,
               "source_end_sec": 3.5, "source_start_sec": 0.0, "playback_rate": 0.5}}),
        json!({"op": "geom", "clip": "clip_bend", "set": {"loop_enabled": true,
               "source_start_sec": 0.0, "source_end_sec": 0.8, "loop_period_sec": 0.8,
               "playback_rate": 1.25, "reversed": true, "duration_sec": 0.7}}),
        json!({"op": "clear", "root": "track_ref"}),
        json!({"op": "compose", "track": "track_ref", "enabled": true}),
        json!({"op": "export", "request": request(vec![
            clip_entry("track_ref", "track_ref", "Rev", 0.0, 4.0, "clip_ref"),
            clip_entry("track_ref", "track_ref", "Loop", 4.0, 6.0, "clip_bend")],
            120.0, 4, "C")}),
        // A loop window past the take's 1.1 s: the reversed anchor is the take end.
        json!({"op": "geom", "clip": "clip_bend", "set": {"source_end_sec": 1.4,
               "loop_period_sec": 1.4}}),
        json!({"op": "export", "request": request(vec![
            clip_entry("track_ref", "track_ref", "Loop", 4.0, 6.0, "clip_bend")],
            120.0, 4, "C")}),
    ]
}

/** Values on bend-rounding boundaries (61 + (k + 0.5) / 4096), three frames each. */
fn dyadic() -> Value {
    json!((0..60)
        .map(|k| json!([3, 61.0 + (f64::from(k) * 3.0 + 0.5) / 4096.0]))
        .collect::<Vec<_>>())
}

/** 200 one-frame runs of uneven values around 61.4. */
fn noisy() -> Value {
    json!((0..200)
        .map(|i| json!([1, 61.0 + f64::from((i * 37 + 11) % 100) / 250.0 + 0.0137]))
        .collect::<Vec<_>>())
}

#[test]
fn pitch_midi_export_matches_fixture() {
    let mut tl = seed();
    let mut names = Names::default();
    names.note_timeline(&tl);
    let script = script();
    let trace: Vec<Value> = script.iter().map(|op| run(&mut tl, &names, op)).collect();
    check_fixture(
        "pitch-midi-export.json",
        &json!({ "script": script, "trace": trace }),
    );
}
