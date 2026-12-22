//! MIDI import commands, replayed by the TypeScript port (stage E7b): the clipboard payload
//! cache (`put` / `read_midi_clipboard_to_memory`, insertion-order eviction), `get_midi_tracks`
//! and `import_midi_to_pitch` (BPM modes, playhead and multi-range selection alignment, gap
//! filling, the mask rollback, target validation) on the `v4-midi-legacy` project through a
//! plain timeline host. MIDI data comes from the synthetic files of
//! `fixtures/ts-port/midi/inputs.json`, by clipboard GUID; file paths only reach the
//! "no such file" checks here (the TS test has no real files).
//!
//! Every step records the result, the history operations, the cached GUIDs and the state hash.
//! The TS test (`frontend/src/tsBackend/session/midiFileCommands.parity.test.ts`) replays the
//! script from the same file and must produce the same.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_midi_commands`.

mod ts_port_support;

use hifishifter_kernel::editor::midi_import::{
    get_midi_tracks, import_midi_to_pitch, put_clipboard_midi, read_midi_clipboard_to_memory,
    ImportMidiToPitchRequest, MidiImportHost,
};
use hifishifter_kernel::editor::ParamHost;
use hifishifter_kernel::midi_export::build_midi_take_bytes;
use hifishifter_kernel::midi_take::MidiTakeData;
use hifishifter_kernel::state::{HistoryOp, PitchAnalysisAlgo, TimelineState};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Mutex;
use ts_port_support::{check_trace, draw, fixtures_dir, seed, Names};

struct Host {
    timeline: Mutex<TimelineState>,
    ops: RefCell<Vec<String>>,
    cache: Mutex<VecDeque<(String, Vec<u8>)>>,
}

impl ParamHost for Host {
    fn timeline(&self) -> &Mutex<TimelineState> {
        &self.timeline
    }
    fn checkpoint_timeline(&self, _timeline: &TimelineState, operation: HistoryOp) {
        assert!(matches!(operation, HistoryOp::ImportMidi), "{operation:?}");
        self.ops.borrow_mut().push("import_midi".to_string());
    }
    fn mark_dirty(&self) {
        self.ops.borrow_mut().push("dirty".to_string());
    }
    fn publish_timeline(&self, _timeline: TimelineState) {
        self.ops.borrow_mut().push("publish".to_string());
    }
}

impl MidiImportHost for Host {
    fn clipboard_midi(&self) -> &Mutex<VecDeque<(String, Vec<u8>)>> {
        &self.cache
    }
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

fn import(request: Value) -> Value {
    json!({ "op": "import", "request": request })
}

/// A file whose notes start at 1 s, at 100 BPM, with a tempo map and no meter: the inputs all
/// start at 0, where the leading-gap and BPM choices cannot show.
fn late_hex() -> String {
    let note = |start: f64, end: f64, pitch: f32| {
        json!({ "start_sec": start, "end_sec": end, "note": pitch, "velocity": 100,
                "channel": 0, "muted": false, "release_velocity": 0 })
    };
    let take: MidiTakeData = serde_json::from_value(json!({
        "source_bpm": 100.0, "ticks_per_beat": 480,
        "tempo_map": [{ "time_sec": 0.0, "bpm": 100.0 }],
        "notes": [note(1.0, 1.1, 62.0), note(1.5, 2.0, 64.0), note(1.6, 1.8, 70.0),
                  note(3.0, 3.5, 50.0)],
    }))
    .unwrap();
    build_midi_take_bytes(&take, 100.0)
        .unwrap()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn script() -> Vec<Value> {
    let late = late_hex();
    let put_late = || json!({"op": "put", "guid": "late", "hex": late});
    let mut steps = vec![
        // ── sources ──
        json!({"op": "tracks", "path": "", "guid": null}),
        json!({"op": "tracks", "path": "/missing/file.mid", "guid": null}),
        json!({"op": "tracks", "path": "", "guid": ""}),
        json!({"op": "tracks", "path": "/missing/file.mid", "guid": "nope"}),
        json!({"op": "read_clipboard", "error": "clipboard locked"}),
        json!({"op": "read_clipboard", "input": "empty"}),
        json!({"op": "read_clipboard", "input": "err_not_midi"}),
        json!({"op": "read_clipboard", "input": "rich"}),
        json!({"op": "put", "guid": "rich", "input": "rich"}),
        json!({"op": "put", "guid": "bend", "input": "bend_range"}),
        json!({"op": "put", "guid": "slow", "input": "no_tempo"}),
        json!({"op": "put", "guid": "smpte", "input": "smpte"}),
        json!({"op": "put", "guid": "silent", "input": "empty_tracks"}),
        json!({"op": "tracks", "path": "", "guid": "rich"}),
        json!({"op": "tracks", "path": "", "guid": "bend"}),
        json!({"op": "tracks", "path": "", "guid": "silent"}),
        // ── targets ──
        import(json!({"clipboardGuid": "rich"})),
        json!({"op": "select", "track": null}),
        import(json!({"clipboardGuid": "rich"})),
        json!({"op": "select", "track": "track_orphan"}),
        json!({"op": "track", "track": "track_orphan", "compose": false, "algo": "world"}),
        import(json!({"clipboardGuid": "rich"})),
        json!({"op": "track", "track": "track_orphan", "compose": true, "algo": "none"}),
        import(json!({"clipboardGuid": "rich"})),
        json!({"op": "select", "track": "track_vox"}),
        json!({"op": "track", "track": "track_bus", "compose": true, "algo": "world"}),
        import(json!({"clipboardGuid": "silent"})),
        import(json!({"clipboardGuid": "rich", "trackIndices": [7, 9]})),
        import(json!({"clipboardGuid": "nope"})),
        import(json!({"midiPath": "/missing/file.mid"})),
        // ── playhead alignment ──
        json!({"op": "put", "guid": "rich", "input": "rich"}),
        import(json!({"clipboardGuid": "rich"})),
        json!({"op": "playhead", "sec": 1.0}),
        json!({"op": "put", "guid": "bend", "input": "bend_range"}),
        import(json!({"clipboardGuid": "bend", "closeLeadingGap": false})),
        json!({"op": "playhead", "sec": -0.25}),
        json!({"op": "put", "guid": "slow", "input": "no_tempo"}),
        import(json!({"clipboardGuid": "slow", "fillGaps": true})),
        json!({"op": "playhead", "sec": 1000.0}),
        json!({"op": "put", "guid": "slow", "input": "no_tempo"}),
        import(json!({"clipboardGuid": "slow"})),
        // ── BPM modes ──
        json!({"op": "playhead", "sec": 2.0}),
        json!({"op": "put", "guid": "rich", "input": "rich"}),
        import(json!({"clipboardGuid": "rich", "noteBpmMode": "project"})),
        json!({"op": "put", "guid": "rich", "input": "rich"}),
        import(json!({"clipboardGuid": "rich", "noteBpmMode": "specified", "specifiedBpm": 60.0})),
        json!({"op": "put", "guid": "rich", "input": "rich"}),
        import(json!({"clipboardGuid": "rich", "noteBpmMode": "specified", "specifiedBpm": -5.0})),
        json!({"op": "put", "guid": "slow", "input": "no_tempo"}),
        import(json!({"clipboardGuid": "slow", "noteBpmMode": "project",
                      "importMidiBpmAsProject": true, "trackIndices": [0]})),
        json!({"op": "put", "guid": "rich", "input": "rich"}),
        import(json!({"clipboardGuid": "rich", "noteBpmMode": "other"})),
        json!({"op": "put", "guid": "rich2", "input": "rich"}),
        import(json!({"clipboardGuid": "rich2", "importMidiBpmAsProject": true})),
        // ── selections ──
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 300,
               "values": [50.0, 51.0, 0.0, 52.0, 53.0, 54.0, 0.0, 0.0, 55.0, 56.0]}),
        json!({"op": "put", "guid": "smpte", "input": "smpte"}),
        import(json!({"clipboardGuid": "smpte",
                      "selectionRanges": [{"startFrame": 300, "frameCount": 3},
                                          {"startFrame": 306, "frameCount": 2}]})),
        json!({"op": "put", "guid": "smpte", "input": "smpte"}),
        import(json!({"clipboardGuid": "smpte", "fillGaps": true,
                      "selectionRanges": [{"startFrame": 320, "frameCount": 0},
                                          {"startFrame": 330, "frameCount": 80}]})),
        json!({"op": "put", "guid": "bend", "input": "bend_range"}),
        import(json!({"clipboardGuid": "bend", "closeLeadingGap": false,
                      "selectionRanges": [{"startFrame": 2000, "frameCount": 50}]})),
        json!({"op": "put", "guid": "bend", "input": "bend_range"}),
        import(json!({"clipboardGuid": "bend", "selectionRanges": []})),
        json!({"op": "put", "guid": "bend", "input": "bend_range"}),
        import(json!({"clipboardGuid": "bend",
                      "selectionRanges": [{"startFrame": 999999, "frameCount": 5}]})),
        // ── gap filling over earlier edits ──
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 4000,
               "values": [70.0, 0.0, 0.0, 0.0, 71.0]}),
        json!({"op": "playhead", "sec": 20.5}),
        json!({"op": "put", "guid": "bend", "input": "bend_range"}),
        import(json!({"clipboardGuid": "bend", "fillGaps": true, "trackIndices": [0, 0]})),
        // ── a file starting at 1 s ──
        put_late(),
        json!({"op": "tracks", "path": "", "guid": "late"}),
        json!({"op": "playhead", "sec": 30.0}),
        import(json!({"clipboardGuid": "late", "fillGaps": true})),
        put_late(),
        json!({"op": "playhead", "sec": 40.0}),
        import(json!({"clipboardGuid": "late", "closeLeadingGap": false})),
        put_late(),
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 4500,
               "values": vec![66.0; 60]}),
        import(json!({"clipboardGuid": "late",
                      "selectionRanges": [{"startFrame": 4500, "frameCount": 60}]})),
        put_late(),
        import(json!({"clipboardGuid": "late", "closeLeadingGap": false,
                      "selectionRanges": [{"startFrame": 5000, "frameCount": 1000}]})),
        put_late(),
        import(json!({"clipboardGuid": "late", "noteBpmMode": "project",
                      "importMidiBpmAsProject": true})),
        // Notes before 0 are skipped, also by the gap filling.
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 150,
               "values": [55.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                          0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                          0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                          0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]}),
        json!({"op": "playhead", "sec": -2.0}),
        put_late(),
        import(json!({"clipboardGuid": "late", "closeLeadingGap": false, "fillGaps": true})),
        // Notes past the end of the curve: the gap filling stops at its end.
        json!({"op": "project_frames"}),
        json!({"op": "playhead_frames_before_end", "frames": 120}),
        put_late(),
        import(json!({"clipboardGuid": "late", "fillGaps": true})),
    ];
    // ── cache eviction: 16 entries, insertion order ──
    for i in 0..17 {
        steps.push(json!({"op": "put", "guid": format!("g{i}"), "input": "no_tempo"}));
    }
    steps.push(json!({"op": "put", "guid": "g5", "input": "rich"}));
    steps.push(json!({"op": "tracks", "path": "", "guid": "g0"}));
    steps.push(json!({"op": "tracks", "path": "", "guid": "g1"}));
    steps.push(json!({"op": "tracks", "path": "", "guid": "g5"}));
    steps
}

fn run(host: &Host, names: &Names, op: &Value, inputs: &serde_json::Map<String, Value>) -> Value {
    let id = |k: &str| names.id(op[k].as_str().unwrap());
    let bytes = |name: &str| unhex(inputs[name].as_str().unwrap());
    match op["op"].as_str().unwrap() {
        "draw" => {
            let mut tl = host.timeline.lock().unwrap();
            let values: Vec<f32> = op["values"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect();
            let first = op["first"].as_u64().unwrap() as usize;
            draw(
                &mut tl,
                &id("root"),
                op["key"].as_str().unwrap(),
                first,
                &values,
            );
            Value::Null
        }
        "select" => {
            let track = op["track"].as_str().map(|t| names.id(t));
            host.timeline.lock().unwrap().selected_track_id = track;
            Value::Null
        }
        "track" => {
            let mut tl = host.timeline.lock().unwrap();
            let track_id = id("track");
            let track = tl.tracks.iter_mut().find(|t| t.id == track_id).unwrap();
            track.compose_enabled = op["compose"].as_bool().unwrap();
            track.pitch_analysis_algo = match op["algo"].as_str().unwrap() {
                "none" => PitchAnalysisAlgo::None,
                _ => PitchAnalysisAlgo::WorldDll,
            };
            Value::Null
        }
        "playhead" => {
            host.timeline.lock().unwrap().playhead_sec = op["sec"].as_f64().unwrap();
            Value::Null
        }
        "put" => {
            let guid = op["guid"].as_str().unwrap().to_string();
            let data = match op["hex"].as_str() {
                Some(hex) => unhex(hex),
                None => bytes(op["input"].as_str().unwrap()),
            };
            put_clipboard_midi(host, guid, data);
            Value::Null
        }
        "project_frames" => {
            let tl = host.timeline.lock().unwrap();
            json!(tl.params_by_root_track[&names.id("track_bus")]
                .pitch_edit
                .len())
        }
        "playhead_frames_before_end" => {
            let mut tl = host.timeline.lock().unwrap();
            let len = tl.params_by_root_track[&names.id("track_bus")]
                .pitch_edit
                .len();
            let frames = len - op["frames"].as_u64().unwrap() as usize;
            tl.playhead_sec = frames as f64 * 5.0 / 1000.0;
            Value::Null
        }
        "read_clipboard" => {
            let data = match op["error"].as_str() {
                Some(error) => Err(error.to_string()),
                None => match op["input"].as_str().unwrap() {
                    "empty" => Ok(Vec::new()),
                    name => Ok(bytes(name)),
                },
            };
            read_midi_clipboard_to_memory(host, data)
        }
        "tracks" => get_midi_tracks(
            host,
            op["path"].as_str().unwrap().to_string(),
            op["guid"].as_str().map(str::to_string),
        ),
        "import" => {
            let request: ImportMidiToPitchRequest =
                serde_json::from_value(op["request"].clone()).unwrap();
            import_midi_to_pitch(host, request)
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn midi_commands_match_fixture() {
    let inputs = inputs();
    let host = Host {
        timeline: Mutex::new(TimelineState::default()),
        ops: RefCell::new(Vec::new()),
        cache: Mutex::new(VecDeque::new()),
    };
    let host = &host;
    check_trace(
        "midi-commands-trace.json",
        script(),
        seed(),
        |tl, names, op| {
            *host.timeline.lock().unwrap() = std::mem::take(tl);
            host.ops.borrow_mut().clear();
            let result = run(host, names, op, &inputs);
            *tl = std::mem::take(&mut *host.timeline.lock().unwrap());
            let cache: Vec<String> = host
                .cache
                .lock()
                .unwrap()
                .iter()
                .map(|(guid, _)| guid.clone())
                .collect();
            json!({ "result": result, "history": *host.ops.borrow(), "cache": cache })
        },
        |_, _| Value::Null,
    );
}
