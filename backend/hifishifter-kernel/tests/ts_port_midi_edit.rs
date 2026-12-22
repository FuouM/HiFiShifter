//! MIDI take editing, replayed by the TypeScript port (stage D3): snapshots, edit patches
//! (`apply_patch` through `TimelineState::edit_midi_take`), the pitch-source flatten, MIDI clip
//! creation, baking a pitch source into a clip and attaching one clip's MIDI to another.
//!
//! As in `ts_port_clip_edits.rs`, the `v4-midi-legacy` project is opened and a fixed script
//! runs on it; every step records its result, a short summary and the blake3 hash of the whole
//! state. An `edit` with `"expectedHash": "current"` uses the take's current content hash.
//!
//! The TS test (`frontend/src/tsBackend/kernel/midiEdit.parity.test.ts`) replays the script
//! from the same file and must produce the same results and hashes.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_midi_edit`.

mod ts_port_support;

use hifishifter_kernel::midi_edit::MidiEditPatch;
use hifishifter_kernel::midi_take::PitchSourceOptions;
use hifishifter_kernel::state::{
    AttachPitchSourceRequest, BakePitchSourceRequest, ClipPolicy, MidiTakeInit, TimelineState,
};
use serde_json::{json, Value};
use ts_port_support::{check_trace, seed, Names};

fn note(start: f64, end: f64, pitch: f64, channel: u8) -> Value {
    json!({"start_sec": start, "end_sec": end, "note": pitch, "velocity": 100, "channel": channel})
}

fn script() -> Vec<Value> {
    vec![
        // ── snapshots and flatten ──
        json!({"op": "snapshot", "clip": "clip_ref", "take": null}),
        json!({"op": "snapshot", "clip": "clip_bend", "take": "take_pure"}),
        json!({"op": "snapshot", "clip": "clip_bend", "take": "missing"}),
        json!({"op": "snapshot", "clip": "clip_audio", "take": null}),
        json!({"op": "snapshot", "clip": "missing", "take": null}),
        json!({"op": "snapshot", "clip": "clip_follow", "take": ""}),
        json!({"op": "flatten", "clip": "clip_bend", "take": "take_bend",
               "options": {"channels": 65535, "flatten": "lowest", "fill_gaps": false}}),
        json!({"op": "flatten", "clip": "clip_ref", "take": null,
               "options": {"channels": 2, "flatten": "highest", "fill_gaps": true}}),
        json!({"op": "flatten", "clip": "clip_ref", "take": null,
               "options": {"channels": 65535, "flatten": "lowest", "fill_gaps": false}}),
        // ── edits ──
        json!({"op": "edit", "clip": "clip_ref", "take": null, "patch": {
            "expectedHash": "current", "step": "notes",
            "ops": [{"type": "insert_notes", "notes": [note(2.5, 3.5, 70.0, 2),
                                                       note(0.25, 0.5, 48.0, 0)]}]}}),
        json!({"op": "edit", "clip": "clip_ref", "take": null, "patch": {
            "expectedHash": "stale", "ops": [{"type": "set_name", "name": "x"}]}}),
        json!({"op": "edit", "clip": "clip_ref", "take": null, "patch": {
            "ops": [{"type": "remove_notes", "indices": [99]}]}}),
        json!({"op": "edit", "clip": "clip_ref", "take": null, "patch": {
            "ops": [{"type": "replace_notes", "notes": []},
                    {"type": "remove_notes", "indices": [0]}]}}),
        json!({"op": "edit", "clip": "clip_ref", "take": null, "patch": {
            "ops": [{"type": "replace_notes", "notes": []},
                    {"type": "replace_notes", "notes": []}]}}),
        json!({"op": "edit", "clip": "clip_ref", "take": null, "patch": {
            "ops": [{"type": "insert_notes", "notes": [note(1.0, 1.0, 60.0, 0)]}]}}),
        json!({"op": "edit", "clip": "clip_ref", "take": null, "patch": {
            "ops": [{"type": "insert_notes", "notes": [note(1.0, 2.0, 128.0, 0)]}]}}),
        json!({"op": "edit", "clip": "clip_ref", "take": null, "patch": {"step": "velocity",
            "ops": [{"type": "remove_notes", "indices": [0, 0]},
                    {"type": "update_notes", "updates": [
                        {"index": 2, "note": note(1.25, 2.75, 63.5, 1)}]},
                    {"type": "set_length", "length_sec": 1.5}]}}),
        json!({"op": "edit", "clip": "clip_bend", "take": "take_pure", "patch": {
            "step": "transform",
            "ops": [{"type": "set_length", "lengthSec": 6.0}, {"type": "set_name", "name": "pure 2"},
                    {"type": "insert_notes", "notes": [note(4.0, 5.5, 74.0, 0)]}]}}),
        json!({"op": "edit", "clip": "clip_bend", "take": null, "patch": {"step": "expression",
            "ops": [{"type": "set_expression", "expression": [
                {"time_sec": 0.5, "kind": {"type": "pitch_bend", "channel": 3, "value": 2048}},
                {"time_sec": 0.2, "kind": {"type": "control_change", "channel": 0,
                                           "controller": 1, "value": 64}}]}]}}),
        json!({"op": "snapshot", "clip": "clip_bend", "take": null}),
        json!({"op": "edit", "clip": "clip_follow", "take": null, "patch": {
            "ops": [{"type": "replace_notes", "notes": [note(0.0, 0.5, 61.0, 0),
                                                        note(0.25, 1.0, 65.0, 0)]}]}}),
        json!({"op": "edit", "clip": "clip_audio", "take": null, "patch": {"ops": []}}),
        json!({"op": "edit", "clip": "clip_ref", "take": "take_none", "patch": {"ops": []}}),
        // ── create ──
        json!({"op": "create", "track": "track_ref", "start": 10.0, "length": 2.0, "name": "",
               "pitch_source": false, "init": null}),
        json!({"op": "create", "track": null, "start": 3.0, "length": 0.001, "name": "Lead",
               "pitch_source": true, "init": {"notes": [note(0.5, 1.5, 67.0, 0)],
                                              "expression": [{"time_sec": 0.75, "kind": {
                                                  "type": "pitch_bend", "channel": 0,
                                                  "value": -4096}}]}}),
        json!({"op": "create", "track": "track_new", "start": 1.0, "length": 1.0, "name": "N",
               "pitch_source": false, "init": null}),
        json!({"op": "create", "track": null, "start": -1.0, "length": 1.0, "name": "x",
               "pitch_source": false, "init": null}),
        json!({"op": "create", "track": null, "start": 1.0, "length": 0.0, "name": "x",
               "pitch_source": false, "init": null}),
        json!({"op": "snapshot", "clip": "clip#2", "take": null}),
        // A pure MIDI take's source end follows a content length it was derived from.
        json!({"op": "edit", "clip": "clip#1", "take": null, "patch": {
            "ops": [{"type": "set_length", "lengthSec": 3.5}]}}),
        // ── bake ──
        json!({"op": "bake", "request": {"sourceClipId": "clip_ref",
                                         "target": "new_track_above"}}),
        json!({"op": "bake", "request": {"sourceClipId": "clip_follow", "target": "same_track",
                                         "name": "  "}}),
        json!({"op": "bake", "request": {"sourceClipId": "clip_bend", "takeId": "take_pure"}}),
        json!({"op": "bake", "request": {"sourceClipId": "clip_ref",
                                         "expectedContentHash": "stale"}}),
        json!({"op": "bake", "request": {"sourceClipId": "clip#2", "name": "Baked",
                                         "target": "new_track_below"}}),
        json!({"op": "bake", "request": {"sourceClipId": "clip_audio"}}),
        // ── attach ──
        json!({"op": "attach", "request": {"clipId": "clip_audio", "sourceClipId": "clip_bend",
                                           "takeId": "take_bend"}}),
        json!({"op": "attach", "request": {"clipId": "clip_ref", "sourceClipId": "clip_ref"}}),
        json!({"op": "attach", "request": {"clipId": "clip_loop", "sourceClipId": "clip_collapsed"}}),
        json!({"op": "attach", "request": {"clipId": "missing", "sourceClipId": "clip_ref"}}),
        json!({"op": "attach", "request": {"clipId": "clip_loop", "sourceClipId": "clip_ref",
                                           "options": {"channels": 1, "flatten": "lowest"}}}),
        json!({"op": "snapshot", "clip": "clip_audio", "take": null}),
        json!({"op": "snapshot", "clip": "clip_loop", "take": null}),
    ]
}

fn policy() -> ClipPolicy {
    ClipPolicy {
        loop_new_clips: true,
        sync_edits_across_takes: true,
    }
}

fn opt_id(names: &Names, v: &Value) -> Option<String> {
    v.as_str().map(|s| names.id(s))
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    json!({
        "clips": tl.clips.iter().map(|c| {
            let midi = c.takes.iter().map(|t| match &t.midi_take {
                Some(d) => format!(
                    "{}:{}n/{}e len={} src={}{}",
                    n(&t.id), d.notes.len(), d.expression.len(), d.length_sec,
                    d.pitch_source.enabled,
                    if t.id.as_str() == c.active_take_id.as_deref().unwrap_or("") { "*" } else { "" },
                ),
                None => format!("{}:-", n(&t.id)),
            }).collect::<Vec<_>>().join(" ");
            format!(
                "{} '{}' track={} start={} length={} color={} [{}]",
                n(&c.id), c.name, n(&c.track_id), c.start_sec, c.length_sec, c.color, midi,
            )
        }).collect::<Vec<_>>(),
        "tracks": tl.tracks.iter().map(|t| format!("{} '{}'", n(&t.id), t.name)).collect::<Vec<_>>(),
        "selected": [tl.selected_track_id.as_deref().map(n), tl.selected_clip_id.as_deref().map(n)],
        "playhead_sec": tl.playhead_sec,
        "project_sec": tl.project_sec,
    })
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    let clip = || names.id(op["clip"].as_str().unwrap());
    let take = || opt_id(names, &op["take"]);
    match op["op"].as_str().unwrap() {
        "snapshot" => match tl.midi_take_snapshot(&clip(), take().as_deref()) {
            Ok(s) => json!({
                "take_id": s.take_id,
                "content_hash": s.content_hash,
                "pitch_source_notes": s.pitch_source_notes,
                "notes": s.data.notes.len(),
            }),
            Err(error) => json!({ "error": error }),
        },
        "flatten" => {
            let options: PitchSourceOptions =
                serde_json::from_value(op["options"].clone()).unwrap();
            let s = tl.midi_take_snapshot(&clip(), take().as_deref()).unwrap();
            json!(s.data.flatten_with(options))
        }
        "edit" => {
            let mut raw = op["patch"].clone();
            if raw["expectedHash"] == "current" {
                let s = tl.midi_take_snapshot(&clip(), take().as_deref()).unwrap();
                raw["expectedHash"] = json!(s.content_hash);
            }
            let patch: MidiEditPatch = serde_json::from_value(raw).unwrap();
            match tl.edit_midi_take(&clip(), take().as_deref(), patch) {
                Ok(data) => json!({ "hash": data.content_hash, "notes": data.notes.len() }),
                Err(error) => json!({ "error": error }),
            }
        }
        "create" => {
            let init: Option<MidiTakeInit> = serde_json::from_value(op["init"].clone()).unwrap();
            let pitch_source = op["pitch_source"]
                .as_bool()
                .unwrap()
                .then(PitchSourceOptions::default);
            match tl.create_midi_clip(
                opt_id(names, &op["track"]),
                op["start"].as_f64().unwrap(),
                op["length"].as_f64().unwrap(),
                op["name"].as_str().unwrap().to_string(),
                pitch_source,
                init,
                policy(),
            ) {
                Ok(id) => json!(id),
                Err(error) => json!({ "error": error }),
            }
        }
        "bake" => {
            let mut request: BakePitchSourceRequest =
                serde_json::from_value(op["request"].clone()).unwrap();
            request.source_clip_id = names.id(&request.source_clip_id);
            let valid = tl.validate_bake_midi_pitch_source(&request);
            match tl.bake_midi_pitch_source(&request, "Pitch Source", policy()) {
                Ok(outcome) => {
                    assert!(valid.is_ok());
                    json!({
                        "clips": outcome.created_clip_ids,
                        "tracks": outcome.created_track_ids,
                        "notes": outcome.note_count,
                    })
                }
                Err(error) => json!({ "error": error, "validate": valid.err() }),
            }
        }
        "attach" => {
            let mut request: AttachPitchSourceRequest =
                serde_json::from_value(op["request"].clone()).unwrap();
            request.clip_id = names.id(&request.clip_id);
            request.source_clip_id = names.id(&request.source_clip_id);
            let valid = tl.validate_attach_midi_pitch_source(&request);
            match tl.attach_midi_pitch_source(
                &request.clip_id,
                &request.source_clip_id,
                request.take_id.as_deref(),
                request.options.unwrap_or_default(),
            ) {
                Ok(outcome) => {
                    json!({ "notes": outcome.note_count, "source": outcome.source_name })
                }
                Err(error) => json!({ "error": error, "validate": valid.err() }),
            }
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn midi_edit_script_trace_matches_the_fixture() {
    check_trace("midi-edit-trace.json", script(), seed(), run, summary);
}
