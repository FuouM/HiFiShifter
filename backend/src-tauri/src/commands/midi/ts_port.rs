//! The MIDI-as-take commands replayed by the TypeScript port (stage E7c): `import_midi_as_take`
//! (sources and their errors, merged and per-track imports, the BPM modes, the leading gap,
//! pitch source on and off, clipboard payloads consumed), `replace_midi_take` (merged and
//! first-track content, the kept source settings, clipboard payloads kept) and
//! `split_midi_clip_tracks` (re-reading the take's file, the errors) on the `v4-midi-legacy`
//! seed.
//!
//! The MIDI files come from `fixtures/ts-port/midi/inputs.json` (and a generated late-start
//! file, inlined in the script); the first step writes them into
//! `fixtures/ts-port/midi/files/` (ignored by git), whose absolute path the trace renames to
//! `<fixtures>`. Each step records a short result (the payload's outcome fields), the history
//! depth and label, the cached clipboard GUIDs, a summary and the blake3 hash of the whole
//! state. The TS test (`frontend/src/tsBackend/session/midiTakeImportCommands.parity.test.ts`)
//! replays the script. Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test
//! --no-default-features --lib midi::ts_port` from `backend/src-tauri`.

use super::{
    import_midi_as_clip, import_midi_as_take, replace_midi_clip_data, replace_midi_take, shared,
    split_midi_clip_tracks,
};
use crate::state::{AppState, TimelineState};
use crate::ts_port_support::{check_trace, fixtures_dir, seed, Names};
use hifishifter_kernel::midi_export::build_midi_take_bytes;
use hifishifter_kernel::midi_take::MidiTakeData;
use hifishifter_kernel::models::TimelineStatePayload;
use hifishifter_kernel::sync::MutexExt;
use serde_json::{json, Value};
use std::path::PathBuf;

fn files_dir() -> PathBuf {
    fixtures_dir().join("ts-port/midi/files")
}

fn inputs() -> serde_json::Map<String, Value> {
    let path = fixtures_dir().join("ts-port/midi/inputs.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn note(start: f64, end: f64, pitch: f32) -> Value {
    json!({ "start_sec": start, "end_sec": end, "note": pitch, "velocity": 100,
            "channel": 0, "muted": false, "release_velocity": 0 })
}

/// A one-track file written from take JSON (at the take's BPM).
fn take_hex(take: Value) -> String {
    let take: MidiTakeData = serde_json::from_value(take).unwrap();
    build_midi_take_bytes(&take, take.source_bpm)
        .unwrap()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Notes from 1 s on at 100 BPM with a tempo map, one named track.
fn late_hex() -> String {
    take_hex(json!({
        "source_bpm": 100.0, "ticks_per_beat": 480, "name": "Late",
        "tempo_map": [{ "time_sec": 0.0, "bpm": 100.0 }],
        "notes": [note(1.0, 1.1, 62.0), note(1.5, 2.0, 64.0), note(1.6, 1.8, 70.0),
                  note(3.0, 3.5, 50.0)],
    }))
}

/// One 50 ms note at 0.3 s: shorter than the 0.1 s clip minimum once the gap is closed.
fn tiny_hex() -> String {
    take_hex(json!({
        "source_bpm": 120.0, "ticks_per_beat": 480, "name": "Tiny",
        "notes": [note(0.3, 0.35, 66.0)],
    }))
}

/// Tempo, a 6/8 meter and D major, all at 0 only: the tempo map import applies them to the
/// project without keeping a map.
fn meter_hex() -> String {
    take_hex(json!({
        "source_bpm": 120.0, "ticks_per_beat": 480, "name": "Meter",
        "tempo_map": [{ "time_sec": 0.0, "bpm": 120.0 }],
        "time_signatures": [{ "time_sec": 0.0, "numerator": 6, "denominator": 8 }],
        "key_signatures": [{ "time_sec": 0.0, "sharps_flats": 2 }],
        "notes": [note(0.75, 1.0, 62.0), note(1.0, 1.5, 66.0)],
    }))
}

/// As `meter_hex` in 6/4: only the denominator differs.
fn meter_quarter_hex() -> String {
    take_hex(json!({
        "source_bpm": 120.0, "ticks_per_beat": 480, "name": "Meter",
        "tempo_map": [{ "time_sec": 0.0, "bpm": 120.0 }],
        "time_signatures": [{ "time_sec": 0.0, "numerator": 6, "denominator": 4 }],
        "key_signatures": [{ "time_sec": 0.0, "sharps_flats": 2 }],
        "notes": [note(0.75, 1.0, 62.0)],
    }))
}

/// A controller event at 0.25 s before the first note at 0.5 s: the gap closes to the event.
fn expression_hex() -> String {
    take_hex(json!({
        "source_bpm": 120.0, "ticks_per_beat": 480, "name": "Expr",
        "expression": [{ "time_sec": 0.25,
                         "kind": { "type": "control_change", "channel": 0, "controller": 1,
                                   "value": 64 } }],
        "notes": [note(0.5, 1.0, 60.0), note(1.0, 1.25, 67.0)],
    }))
}

/// `<midi>/name` in the script is a file of the files folder.
fn path(v: &Value) -> String {
    let s = v.as_str().unwrap_or_default();
    match s.strip_prefix("<midi>/") {
        Some(name) => files_dir().join(name).to_string_lossy().into_owned(),
        None => s.to_string(),
    }
}

fn script() -> Vec<Value> {
    let take = |req: Value| json!({"op": "take", "req": req});
    let replace = |req: Value| json!({"op": "replace", "req": req});
    let split =
        |clip: &str, indices: Value| json!({"op": "split", "clip": clip, "indices": indices});
    let put = |guid: &str, input: &str| json!({"op": "put", "guid": guid, "input": input});
    let put_late = json!({"op": "put", "guid": "late", "hex": late_hex()});
    vec![
        json!({"op": "files", "files": {
            "rich.mid": {"input": "rich"}, "bend.mid": {"input": "bend_range"},
            "silent.mid": {"input": "empty_tracks"}, "late.mid": {"hex": late_hex()},
            "tiny.mid": {"hex": tiny_hex()}, "expr.mid": {"hex": expression_hex()},
        }}),
        // ── sources ──
        take(json!({"midiPath": "<midi>/missing.mid"})),
        take(json!({"midiPath": ""})),
        take(json!({"midiPath": "<midi>/rich.mid", "clipboardGuid": ""})),
        take(json!({"midiPath": "", "clipboardGuid": "nope"})),
        take(json!({"midiPath": "<midi>/rich.mid", "trackIndices": [9]})),
        take(json!({"midiPath": "<midi>/silent.mid"})),
        // A track without notes: the error comes after the checkpoint.
        take(json!({"midiPath": "<midi>/rich.mid", "trackIndices": [0]})),
        take(json!({"midiPath": "<midi>/rich.mid", "trackIndices": [0], "multiTrackMerge": false})),
        // ── imports ──
        take(json!({"midiPath": "<midi>/rich.mid", "startSec": 2.0})),
        take(
            json!({"midiPath": "<midi>/rich.mid", "startSec": 1.5, "trackId": "track_ref",
                    "multiTrackMerge": false, "midiPitchSource": false,
                    "noteBpmMode": "project"}),
        ),
        put_late.clone(),
        take(
            json!({"midiPath": "<midi>/rich.mid", "clipboardGuid": "late", "startSec": -1.0,
                    "trackId": "track_bus", "noteBpmMode": "specified", "specifiedBpm": 50.0,
                    "closeLeadingGap": false, "importMidiBpmAsProject": true}),
        ),
        take(json!({"midiPath": "", "clipboardGuid": "late"})),
        put_late.clone(),
        take(
            json!({"midiPath": "", "clipboardGuid": "late", "noteBpmMode": "project",
                    "importMidiBpmAsProject": true, "midiPitchSource": false,
                    "startSec": 3.0}),
        ),
        take(
            json!({"midiPath": "<midi>/late.mid", "noteBpmMode": "specified",
                    "specifiedBpm": -5.0, "closeLeadingGap": true, "midiPitchSource": false,
                    "trackId": "track_new", "startSec": 0.5}),
        ),
        take(
            json!({"midiPath": "<midi>/late.mid", "noteBpmMode": "specified",
                    "specifiedBpm": 200.0, "trackIndices": [0, 0, 4]}),
        ),
        take(
            json!({"midiPath": "<midi>/bend.mid", "multiTrackMerge": false, "startSec": 7.0,
                    "trackId": "track_vox2"}),
        ),
        take(
            json!({"midiPath": "<midi>/rich.mid", "multiTrackMerge": false,
                    "trackIndices": [2, 1], "closeLeadingGap": false}),
        ),
        take(
            json!({"midiPath": "<midi>/late.mid", "multiTrackMerge": false, "startSec": 4.0,
                    "trackId": "track_orphan"}),
        ),
        take(json!({"midiPath": "<midi>/rich.mid", "trackIndices": [1, 1], "startSec": 8.0})),
        take(json!({"midiPath": "<midi>/tiny.mid", "startSec": 9.0})),
        take(json!({"midiPath": "<midi>/tiny.mid", "startSec": 9.5, "multiTrackMerge": false})),
        take(json!({"midiPath": "<midi>/expr.mid", "startSec": 10.0})),
        take(
            json!({"midiPath": "<midi>/expr.mid", "startSec": 11.0, "multiTrackMerge": false,
                    "midiPitchSource": false, "closeLeadingGap": true}),
        ),
        // ── split ──
        split("nope", json!([])),
        split("clip_audio", json!([])),
        split("clip_ref", json!([])),
        json!({"op": "select_clip", "clip": "clip#1"}),
        split("clip#1", json!([9])),
        split("clip#1", json!([0])),
        split("clip#1", json!([])),
        json!({"op": "set_source", "clip": "clip#2", "path": "<midi>/gone.mid"}),
        split("clip#2", json!([])),
        json!({"op": "set_source", "clip": "clip#2", "path": "<midi>/rich.mid"}),
        split("clip#2", json!([2])),
        // ── replace ──
        replace(json!({"clipId": "nope", "midiPath": "<midi>/late.mid"})),
        replace(json!({"clipId": "clip_audio", "midiPath": "<midi>/late.mid"})),
        replace(json!({"clipId": "clip#4", "midiPath": "<midi>/missing.mid"})),
        replace(json!({"clipId": "clip#4", "midiPath": "<midi>/silent.mid"})),
        replace(json!({"clipId": "clip#4", "midiPath": "<midi>/rich.mid", "trackIndices": [7]})),
        replace(json!({"clipId": "clip#4", "midiPath": "<midi>/rich.mid", "trackIndices": [0]})),
        replace(json!({"clipId": "clip#4", "midiPath": "<midi>/rich.mid"})),
        replace(json!({"clipId": "clip#5", "midiPath": "<midi>/rich.mid",
                       "multiTrackMerge": false, "trackIndices": [2, 1],
                       "closeLeadingGap": true, "noteBpmMode": "specified",
                       "specifiedBpm": 240.0})),
        json!({"op": "clip_fields", "clip": "clip#5", "source_start_sec": 0.25,
               "playback_rate": 1.5, "clip_playback_rate": 0.5, "reversed": true}),
        replace(json!({"clipId": "clip#5", "midiPath": "<midi>/expr.mid",
                       "closeLeadingGap": true})),
        put("rich", "rich"),
        replace(
            json!({"clipId": "clip_ref", "midiPath": "", "clipboardGuid": "rich",
                       "noteBpmMode": "project", "importMidiBpmAsProject": false}),
        ),
        replace(json!({"clipId": "clip_bend", "midiPath": "<midi>/late.mid",
                       "importMidiBpmAsProject": true, "noteBpmMode": "project",
                       "multiTrackMerge": false})),
        // The project takes the file's 120 BPM: the notes keep the file's timing.
        replace(json!({"clipId": "clip_bend", "midiPath": "<midi>/rich.mid",
                       "importMidiBpmAsProject": true, "noteBpmMode": "project"})),
    ]
}

fn opt_str(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

fn indices(v: &Value) -> Vec<usize> {
    v.as_array()
        .map(|a| a.iter().map(|i| i.as_u64().unwrap() as usize).collect())
        .unwrap_or_default()
}

fn outcome(p: TimelineStatePayload) -> Value {
    json!({
        "ok": p.ok,
        "missing_files": p.missing_files,
        "created_clip_ids": p.created_clip_ids,
        "created_track_ids": p.created_track_ids,
        "selected_clip_id": p.selected_clip_id,
        "bpm": p.bpm,
    })
}

fn run(state: &AppState, tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    *state.timeline.lock_or_recover() = tl.clone();
    let params_before = tl.params_by_root_track.clone();
    let id = |v: &Value| names.id(v.as_str().unwrap());
    let req = &op["req"];
    let result = match op["op"].as_str().unwrap() {
        "files" => {
            let inputs = inputs();
            std::fs::create_dir_all(files_dir()).unwrap();
            for (name, file) in op["files"].as_object().unwrap() {
                let hex = match file["input"].as_str() {
                    Some(input) => inputs[input].as_str().unwrap().to_string(),
                    None => file["hex"].as_str().unwrap().to_string(),
                };
                std::fs::write(files_dir().join(name), unhex(&hex)).unwrap();
            }
            Value::Null
        }
        "put" => {
            let hex = match op["input"].as_str() {
                Some(input) => inputs()[input].as_str().unwrap().to_string(),
                None => op["hex"].as_str().unwrap().to_string(),
            };
            shared::put_clipboard_midi(state, op["guid"].as_str().unwrap().into(), unhex(&hex));
            Value::Null
        }
        "clean" => {
            state.project.lock_or_recover().dirty = false;
            Value::Null
        }
        "select_clip" => {
            state.timeline.lock_or_recover().selected_clip_id = Some(id(&op["clip"]));
            Value::Null
        }
        "clip_fields" => {
            let mut live = state.timeline.lock_or_recover();
            let clip_id = id(&op["clip"]);
            let clip = live.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            clip.set_source_start_sec(op["source_start_sec"].as_f64().unwrap());
            clip.set_playback_rate(op["playback_rate"].as_f64().unwrap() as f32);
            clip.clip_playback_rate = op["clip_playback_rate"].as_f64().unwrap() as f32;
            clip.set_reversed(op["reversed"].as_bool().unwrap());
            live.sync_clip_takes_from_flat();
            Value::Null
        }
        "set_source" => {
            let mut live = state.timeline.lock_or_recover();
            let clip_id = id(&op["clip"]);
            let clip = live.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            let mut data = clip.midi_take().clone().unwrap();
            data.source_path = path(&op["path"]);
            clip.set_midi_take(data);
            Value::Null
        }
        "take" => outcome(import_midi_as_take(
            state,
            path(&req["midiPath"]),
            indices(&req["trackIndices"]),
            req["trackId"].as_str().map(|t| names.id(t)),
            req["startSec"].as_f64().unwrap_or(0.0),
            req["multiTrackMerge"].as_bool(),
            opt_str(&req["noteBpmMode"]),
            req["specifiedBpm"].as_f64(),
            req["importMidiBpmAsProject"].as_bool(),
            opt_str(&req["clipboardGuid"]),
            req["closeLeadingGap"].as_bool(),
            req["midiPitchSource"].as_bool(),
        )),
        "replace" => outcome(replace_midi_take(
            state,
            id(&req["clipId"]),
            path(&req["midiPath"]),
            indices(&req["trackIndices"]),
            opt_str(&req["noteBpmMode"]),
            req["specifiedBpm"].as_f64(),
            req["importMidiBpmAsProject"].as_bool(),
            opt_str(&req["clipboardGuid"]),
            req["closeLeadingGap"].as_bool(),
            req["multiTrackMerge"].as_bool(),
        )),
        "split" => outcome(split_midi_clip_tracks(
            state,
            id(&op["clip"]),
            indices(&op["indices"]),
        )),
        "clip" => outcome(import_midi_as_clip(
            state,
            path(&req["midiPath"]),
            indices(&req["trackIndices"]),
            req["trackId"].as_str().map(|t| names.id(t)),
            req["startSec"].as_f64().unwrap_or(0.0),
            req["fillGaps"].as_bool(),
            req["multiTrackMerge"].as_bool(),
            opt_str(&req["noteBpmMode"]),
            req["specifiedBpm"].as_f64(),
            req["importMidiBpmAsProject"].as_bool(),
            opt_str(&req["clipboardGuid"]),
            req["closeLeadingGap"].as_bool(),
            req["importMidiAsTempoMap"].as_bool(),
            req["importMidiTempo"].as_bool(),
            req["importMidiTimeSignature"].as_bool(),
            req["importMidiKeySignature"].as_bool(),
        )),
        "replace_data" => outcome(replace_midi_clip_data(
            state,
            id(&req["clipId"]),
            path(&req["midiPath"]),
            indices(&req["trackIndices"]),
            req["fillGaps"].as_bool(),
            opt_str(&req["noteBpmMode"]),
            req["specifiedBpm"].as_f64(),
            req["importMidiBpmAsProject"].as_bool(),
            opt_str(&req["clipboardGuid"]),
            req["closeLeadingGap"].as_bool(),
        )),
        other => panic!("unknown op {other}"),
    };
    if matches!(op["op"].as_str(), Some("clip" | "replace_data")) {
        state.timeline.lock_or_recover().params_by_root_track = params_before;
    }
    *tl = state.timeline.lock_or_recover().clone();
    let history = state.timeline_history.lock_or_recover();
    let cache: Vec<String> = state
        .clipboard_midi_cache
        .lock_or_recover()
        .iter()
        .map(|(guid, _)| guid.clone())
        .collect();
    let p = state.project.lock_or_recover();
    json!({
        "result": result,
        "project": format!(
            "{}/{} scale={} custom={} dirty={}",
            p.beats_per_bar, p.time_signature_denominator, p.base_scale, p.use_custom_scale,
            p.dirty,
        ),
        "history": history.records.len(),
        "label": history.records.last().and_then(|r| r.label.clone()),
        "cache": cache,
    })
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    json!({
        "tracks": tl.tracks.iter().map(|t| format!(
            "{} '{}' parent={} order={}",
            n(&t.id), t.name, t.parent_id.as_deref().map(n).unwrap_or_default(), t.order,
        )).collect::<Vec<_>>(),
        "clips": tl.clips.iter().map(|c| format!(
            "{} on {} '{}' at {} len {} {} notes={}",
            n(&c.id), n(&c.track_id), c.name, c.start_sec, c.length_sec, c.color,
            c.midi_take().as_ref().map_or(0, |m| m.notes.len()),
        )).collect::<Vec<_>>(),
        "bpm": tl.bpm,
        "selected_clip": tl.selected_clip_id.as_deref().map(n),
    })
}

#[test]
fn midi_take_import_trace_matches_fixture() {
    let state = AppState::default();
    check_trace(
        "midi-take-import-trace.json",
        script(),
        seed(),
        |tl, names, op| run(&state, tl, names, op),
        summary,
    );
}

/// The MIDI-as-clip commands (stage E7d): `import_midi_as_clip` (sources and errors, merged and
/// per-group clips, the BPM modes, the leading gap, gap filling, the tempo map from the file's
/// tempo, meter and key events, clipboard payloads) and `replace_midi_clip_data`. Same files,
/// ops and recording as the take trace; each step also records the project's meter, scale and
/// dirty flag. The commands end by scheduling the pitch analysis of the clips' roots, which
/// assembles the roots' curves at once here (stage F; `SessionHost.schedulePitchOrig` on the
/// TS side, absent in the TS test): `run` puts the parameter curves back after these two ops.
/// The commands themselves never write them, so a TS change to them still shows.
fn clip_script() -> Vec<Value> {
    let clip = |req: Value| json!({"op": "clip", "req": req});
    let replace = |req: Value| json!({"op": "replace_data", "req": req});
    let put = |guid: &str, input: &str| json!({"op": "put", "guid": guid, "input": input});
    let put_late = json!({"op": "put", "guid": "late", "hex": late_hex()});
    vec![
        json!({"op": "files", "files": {
            "rich.mid": {"input": "rich"}, "bend.mid": {"input": "bend_range"},
            "silent.mid": {"input": "empty_tracks"}, "late.mid": {"hex": late_hex()},
            "notempo.mid": {"input": "no_tempo"}, "smpte.mid": {"input": "smpte"},
            "tiny.mid": {"hex": tiny_hex()}, "meter.mid": {"hex": meter_hex()},
            "meter4.mid": {"hex": meter_quarter_hex()},
        }}),
        // ── sources ──
        clip(json!({"midiPath": "<midi>/missing.mid"})),
        clip(json!({"midiPath": "", "clipboardGuid": "nope"})),
        clip(json!({"midiPath": "<midi>/silent.mid"})),
        clip(json!({"midiPath": "<midi>/silent.mid", "multiTrackMerge": false})),
        clip(json!({"midiPath": "<midi>/rich.mid", "trackIndices": [0]})),
        clip(json!({"midiPath": "<midi>/rich.mid", "trackIndices": [9],
                    "multiTrackMerge": false})),
        // ── merged ──
        clip(json!({"midiPath": "<midi>/rich.mid", "startSec": 1.0})),
        clip(
            json!({"midiPath": "<midi>/late.mid", "startSec": 2.0, "trackId": "track_ref",
                    "closeLeadingGap": false, "fillGaps": true, "noteBpmMode": "project"}),
        ),
        put_late.clone(),
        // A merged import keeps the clipboard payload.
        clip(
            json!({"midiPath": "", "clipboardGuid": "late", "trackId": "track_new",
                    "noteBpmMode": "specified", "specifiedBpm": 50.0, "startSec": -2.0}),
        ),
        clip(
            json!({"midiPath": "<midi>/rich.mid", "trackIndices": [2, 1, 2, 7],
                    "startSec": 3.0}),
        ),
        // ── per group ──
        clip(
            json!({"midiPath": "<midi>/rich.mid", "multiTrackMerge": false,
                    "trackId": "track_bus", "fillGaps": true, "startSec": 0.5}),
        ),
        clip(
            json!({"midiPath": "<midi>/rich.mid", "multiTrackMerge": false,
                    "trackIndices": [2, 0, 1], "closeLeadingGap": false}),
        ),
        clip(
            json!({"midiPath": "", "clipboardGuid": "late", "multiTrackMerge": false,
                    "trackId": "track_vox2", "noteBpmMode": "project"}),
        ),
        clip(
            json!({"midiPath": "<midi>/bend.mid", "multiTrackMerge": false,
                    "trackId": "track_orphan"}),
        ),
        // ── tempo map ──
        clip(json!({"midiPath": "<midi>/rich.mid", "importMidiAsTempoMap": true})),
        clip(
            json!({"midiPath": "<midi>/rich.mid", "importMidiAsTempoMap": true,
                    "importMidiKeySignature": true, "startSec": 4.0}),
        ),
        clip(
            json!({"midiPath": "<midi>/rich.mid", "importMidiAsTempoMap": true,
                    "importMidiTempo": false, "importMidiTimeSignature": false,
                    "importMidiKeySignature": true, "startSec": 5.0}),
        ),
        clip(json!({"midiPath": "<midi>/late.mid", "importMidiAsTempoMap": true})),
        clip(json!({"midiPath": "<midi>/late.mid", "importMidiAsTempoMap": true})),
        clip(json!({"midiPath": "<midi>/notempo.mid", "importMidiAsTempoMap": true})),
        clip(
            json!({"midiPath": "<midi>/rich.mid", "importMidiAsTempoMap": true,
                    "importMidiBpmAsProject": true, "noteBpmMode": "project",
                    "multiTrackMerge": false}),
        ),
        clip(
            json!({"midiPath": "<midi>/notempo.mid", "importMidiAsTempoMap": true,
                    "importMidiTempo": false, "importMidiTimeSignature": false}),
        ),
        clip(
            json!({"midiPath": "<midi>/smpte.mid", "importMidiAsTempoMap": true,
                    "importMidiBpmAsProject": true}),
        ),
        // The point at 0 alone sets the project's BPM, meter and key; then nothing changes.
        clip(
            json!({"midiPath": "<midi>/meter.mid", "importMidiAsTempoMap": true,
                    "importMidiKeySignature": true, "startSec": 6.0}),
        ),
        clip(
            json!({"midiPath": "<midi>/meter.mid", "importMidiAsTempoMap": true,
                    "importMidiKeySignature": true, "startSec": 6.5}),
        ),
        clip(
            json!({"midiPath": "<midi>/meter.mid", "importMidiAsTempoMap": true,
                    "importMidiTempo": false, "startSec": 7.0}),
        ),
        // Only the denominator changes; a saved project turns dirty.
        json!({"op": "clean"}),
        clip(
            json!({"midiPath": "<midi>/meter4.mid", "importMidiAsTempoMap": true,
                    "importMidiKeySignature": true, "startSec": 7.0}),
        ),
        // No tempo, meter or key events and no map: nothing to checkpoint for the map.
        clip(
            json!({"midiPath": "<midi>/notempo.mid", "importMidiAsTempoMap": true,
                    "startSec": 7.2}),
        ),
        clip(
            json!({"midiPath": "<midi>/late.mid", "importMidiBpmAsProject": true,
                    "startSec": 7.5}),
        ),
        clip(json!({"midiPath": "<midi>/tiny.mid", "startSec": 8.0})),
        clip(
            json!({"midiPath": "<midi>/tiny.mid", "startSec": 8.5, "closeLeadingGap": false,
                    "multiTrackMerge": false}),
        ),
        // The point at 0 alone sets the project's BPM, meter and key; then nothing changes.
        clip(
            json!({"midiPath": "<midi>/meter.mid", "importMidiAsTempoMap": true,
                    "importMidiKeySignature": true, "startSec": 6.0}),
        ),
        clip(
            json!({"midiPath": "<midi>/meter.mid", "importMidiAsTempoMap": true,
                    "importMidiKeySignature": true, "startSec": 6.5}),
        ),
        clip(
            json!({"midiPath": "<midi>/meter.mid", "importMidiAsTempoMap": true,
                    "importMidiTempo": false, "startSec": 7.0}),
        ),
        clip(
            json!({"midiPath": "<midi>/late.mid", "importMidiBpmAsProject": true,
                    "startSec": 7.5}),
        ),
        clip(json!({"midiPath": "<midi>/tiny.mid", "startSec": 8.0})),
        clip(
            json!({"midiPath": "<midi>/tiny.mid", "startSec": 8.5, "closeLeadingGap": false,
                    "multiTrackMerge": false}),
        ),
        // ── replace ──
        replace(json!({"clipId": "nope", "midiPath": "<midi>/late.mid"})),
        replace(json!({"clipId": "clip#1", "midiPath": "<midi>/missing.mid"})),
        replace(json!({"clipId": "clip#1", "midiPath": "<midi>/silent.mid"})),
        replace(json!({"clipId": "clip#1", "midiPath": "<midi>/late.mid",
                       "closeLeadingGap": false, "fillGaps": true})),
        json!({"op": "clip_fields", "clip": "clip#2", "source_start_sec": 0.5,
               "playback_rate": 2.0, "clip_playback_rate": 0.75, "reversed": true}),
        replace(json!({"clipId": "clip#2", "midiPath": "<midi>/rich.mid",
                       "trackIndices": [1], "noteBpmMode": "specified",
                       "specifiedBpm": 240.0})),
        put("rich", "rich"),
        replace(
            json!({"clipId": "clip_audio", "midiPath": "", "clipboardGuid": "rich",
                       "importMidiBpmAsProject": true, "noteBpmMode": "project"}),
        ),
        replace(json!({"clipId": "clip_ref", "midiPath": "", "clipboardGuid": "rich"})),
        replace(json!({"clipId": "clip_ref", "midiPath": "<midi>/late.mid", "fillGaps": true})),
        replace(json!({"clipId": "clip_follow", "midiPath": "<midi>/tiny.mid"})),
    ]
}

#[test]
fn midi_clip_import_trace_matches_fixture() {
    let state = AppState::default();
    check_trace(
        "midi-clip-import-trace.json",
        clip_script(),
        seed(),
        |tl, names, op| run(&state, tl, names, op),
        summary,
    );
}
