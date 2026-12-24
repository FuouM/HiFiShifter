//! `import_project` replayed by the TypeScript port (stage G3): merges of whole projects into
//! the `v4-midi-legacy` seed (appended, at the playhead), the tempo map taken over or skipped
//! (the project has one, placing at the playhead, the switch off), notes appended with and
//! without the current ones, empty projects with and without notes, a v3 project (the legacy
//! Loop and source-end steps), a name taken from the path, and the parse failures.
//!
//! The imported projects are the seed's own project file with a patch of top-level fields
//! (`timeline` fields patched one by one); the first steps write them into
//! `fixtures/ts-port/project-import/files/` (ignored by git), whose absolute path the trace
//! renames to `<fixtures>`. Each step records the reply's outcome fields, the project's notes,
//! dirty flag and meter, the history depth and label, a summary and the blake3 hash of the
//! whole state. The TS test (`frontend/src/tsBackend/session/projectImportCommands.parity.test.ts`)
//! replays the script. Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test
//! --no-default-features --lib project_import::ts_port` from `backend/src-tauri`.

use super::import_project_inner;
use crate::state::{AppState, TimelineState};
use crate::ts_port_support::{check_trace, fixtures_dir, seed, Names};
use hifishifter_kernel::sync::MutexExt;
use serde_json::{json, Value};
use std::path::PathBuf;

fn files_dir() -> PathBuf {
    fixtures_dir().join("ts-port/project-import/files")
}

fn path(v: &Value) -> String {
    let s = v.as_str().unwrap();
    match s.strip_prefix("<files>/") {
        Some(name) => files_dir().join(name).to_string_lossy().into_owned(),
        None => s.to_string(),
    }
}

/// The seed's project file with `patch` applied (`timeline` merged field by field, `tracks`
/// set on every track).
fn patched(patch: &Value) -> Vec<u8> {
    let base = fixtures_dir().join("projects/v4-midi-legacy.json");
    let mut pf: Value = serde_json::from_slice(&std::fs::read(base).unwrap()).unwrap();
    for (key, value) in patch.as_object().unwrap() {
        if key == "timeline" {
            for (tk, tv) in value.as_object().unwrap() {
                pf["timeline"][tk] = tv.clone();
            }
        } else if key == "tracks" {
            for track in pf["timeline"]["tracks"].as_array_mut().unwrap() {
                for (tk, tv) in value.as_object().unwrap() {
                    track[tk] = tv.clone();
                }
            }
        } else {
            pf[key] = value.clone();
        }
    }
    serde_json::to_vec(&pf).unwrap()
}

fn script() -> Vec<Value> {
    // No pitch analysis on the imported roots: its assembly writes their curves at once here,
    // and it is stage F on the TS side.
    let write = |name: &str, mut patch: Value| {
        patch["tracks"] = json!({"pitch_analysis_algo": "none"});
        json!({"op": "write", "name": name, "patch": patch})
    };
    let import = |file: &str, place: Value, tempo: Value| json!({"op": "import", "path": format!("<files>/{file}"), "place": place, "tempo": tempo});
    let empty = json!({"tracks": [], "clips": [], "params_by_root_track": {}});
    vec![
        write("base.json", json!({})),
        write(
            "notes.json",
            json!({"name": "", "notes_markdown": "Imported notes\nsecond line"}),
        ),
        write(
            "empty.json",
            json!({"name": "Blank", "notes_markdown": "Only notes", "timeline": empty}),
        ),
        write("quiet.json", json!({"timeline": empty})),
        write("v3.json", json!({"version": 3, "name": "Old"})),
        json!({"op": "write", "name": "garbage.json", "text": "not a project"}),
        // The seed has a tempo map: the imported one is skipped.
        import("base.json", Value::Null, Value::Null),
        json!({"op": "clean"}),
        json!({"op": "clear_tempo"}),
        // A blank name comes from the path; the tempo map is taken over; the notes replace the
        // blank current ones.
        import("notes.json", json!(false), Value::Null),
        // Now the project has a map; the notes go under the current ones.
        import("notes.json", Value::Null, json!(true)),
        json!({"op": "clear_tempo"}),
        import("base.json", Value::Null, json!(false)),
        json!({"op": "playhead", "sec": 12.5}),
        import("base.json", json!(true), json!(true)),
        json!({"op": "clean"}),
        import("empty.json", Value::Null, Value::Null),
        json!({"op": "clean"}),
        import("quiet.json", json!(true), Value::Null),
        json!({"op": "clear_tempo"}),
        import("v3.json", Value::Null, Value::Null),
        import("garbage.json", Value::Null, Value::Null),
        import("missing.json", Value::Null, Value::Null),
    ]
}

/// The reply without its timeline (the state hash covers that).
fn outcome(reply: &Value) -> Value {
    let keys = [
        "ok",
        "error",
        "empty",
        "sourceProject",
        "importedTrackCount",
        "importedClipCount",
        "tempoMapImported",
        "tempoMapSkipped",
        "missing_files",
        "revision",
        "bpm",
    ];
    let mut out = serde_json::Map::new();
    for key in keys {
        if let Some(v) = reply.get(key) {
            out.insert(key.to_string(), v.clone());
        }
    }
    Value::Object(out)
}

fn run(state: &AppState, tl: &mut TimelineState, _names: &Names, op: &Value) -> Value {
    *state.timeline.lock_or_recover() = tl.clone();
    let result = match op["op"].as_str().unwrap() {
        "write" => {
            std::fs::create_dir_all(files_dir()).unwrap();
            let bytes = match op["text"].as_str() {
                Some(text) => text.as_bytes().to_vec(),
                None => patched(&op["patch"]),
            };
            std::fs::write(files_dir().join(op["name"].as_str().unwrap()), bytes).unwrap();
            Value::Null
        }
        "clean" => {
            state.project.lock_or_recover().dirty = false;
            Value::Null
        }
        "clear_tempo" => {
            state.timeline.lock_or_recover().tempo_map = None;
            Value::Null
        }
        "playhead" => {
            state.timeline.lock_or_recover().playhead_sec = op["sec"].as_f64().unwrap();
            Value::Null
        }
        "import" => outcome(&import_project_inner(
            state,
            path(&op["path"]),
            op["place"].as_bool(),
            op["tempo"].as_bool(),
            hifishifter_kernel::state::HistorySource::Human,
            None,
            &|_, _| {},
        )),
        other => panic!("unknown op {other}"),
    };
    *tl = state.timeline.lock_or_recover().clone();
    let history = state.timeline_history.lock_or_recover();
    let p = state.project.lock_or_recover();
    json!({
        "result": result,
        "project": format!(
            "{} {}/{} dirty={}",
            p.name, p.beats_per_bar, p.time_signature_denominator, p.dirty,
        ),
        "notes": p.notes_markdown,
        "history": history.records.len(),
        "label": history.records.last().and_then(|r| r.label.clone()),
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
            "{} on {} '{}' at {} len {} loop={}",
            n(&c.id), n(&c.track_id), c.name, c.start_sec, c.length_sec, c.loop_enabled(),
        )).collect::<Vec<_>>(),
        "bpm": tl.bpm,
        "tempo_points": tl.tempo_map.as_ref().map(Vec::len),
    })
}

#[test]
fn project_import_trace_matches_fixture() {
    let state = AppState::default();
    check_trace(
        "project-import-trace.json",
        script(),
        seed(),
        |tl, names, op| run(&state, tl, names, op),
        summary,
    );
}
