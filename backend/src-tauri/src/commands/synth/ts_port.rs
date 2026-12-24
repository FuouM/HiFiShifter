//! The audio export commands replayed by the TypeScript port (stage F3): the dialog defaults,
//! the plan, project / separated / quick exports and the older save commands, over a small track
//! tree. Covered: ranges, target resolution and order, name patterns (tokens, folders, repeated
//! names, invalid characters, odd `%`), formats and rates, stored settings with unknown values,
//! files that exist already, and every error reply.
//!
//! The exports really render, into `fixtures/ts-port/export/files/` (ignored by git), whose
//! absolute path the trace renames to `<fixtures>`. Each step records the reply and, when they
//! changed, the stored export settings. Progress events need a running app and are not here. The
//! TS test is `frontend/src/tsBackend/session/exportCommands.parity.test.ts`. Regenerate with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --lib synth::ts_port` from
//! `backend/src-tauri`.

use super::*;
use crate::state::TimelineState;
use crate::ts_port_support::{check_fixture, fixtures_dir, Names};
use serde_json::{json, Value};

const FILES: &str = "<fixtures>/ts-port/export/files";

/// `<fixtures>` and `<files>` in a script value as absolute paths.
fn absolute(value: &Value) -> Value {
    let text = value.to_string().replace("<files>", FILES).replace(
        "<fixtures>",
        &fixtures_dir().to_string_lossy().replace('\\', "/"),
    );
    serde_json::from_str(&text).unwrap()
}

fn track(id: &str, name: &str, parent: Option<&str>, order: i32) -> Value {
    json!({"id": id, "name": name, "parent_id": parent, "order": order, "muted": false,
           "solo": false, "volume": 1.0, "compose_enabled": false,
           "pitch_analysis_algo": "none", "color": "#000000"})
}

fn clip(id: &str, track: &str, start: f64, length: f64) -> Value {
    json!({
        "id": id, "track_id": track, "name": id, "start_sec": start, "length_sec": length,
        "color": "#000000", "active_take_id": format!("{id}_t"),
        "takes": [{
            "id": format!("{id}_t"), "name": id,
            "source_path": "<fixtures>/ts-port/channel/mono16.wav",
            "duration_sec": 1.0, "source_start_sec": 0.0, "source_end_sec": length,
            "playback_rate": 1.0,
        }],
    })
}

fn timeline() -> Value {
    let mut hushed = track("hushed", "Hushed", None, 3);
    hushed["muted"] = json!(true);
    let mut lost = clip("lost", "bass", 0.0, 0.2);
    lost["takes"][0]["source_path"] = json!("<files>/no such file.wav");
    json!({
        "bpm": 120.0, "project_sec": 1.0,
        "tracks": [
            track("lead", "Lead: a/b?", None, 1), track("dub", "Dub", Some("lead"), 1),
            track("dub2", "Dub", Some("lead"), 0), track("bass", "$& 100%", None, 0),
            track("deep", " ", Some("dub"), 0), hushed, track("stray", "Stray", Some("gone"), 9),
        ],
        "clips": [
            clip("a", "lead", 0.0, 0.25), clip("b", "dub", 0.2, 0.3), clip("c", "bass", 0.5, 0.25),
            lost, clip("d", "hushed", 0.0, 0.1), clip("e", "deep", 0.3, 0.1),
        ],
    })
}

fn script() -> Vec<Value> {
    let all = json!({"kind": "all"});
    let project = |extra: Value| {
        let mut request = json!({"mode": "project", "range": all,
            "projectOutputDir": "<files>/project", "sampleRate": 8000});
        merge(&mut request, extra);
        request
    };
    let target = |kind: &str, id: &str| json!({"kind": kind, "trackId": id});
    let targets = json!([
        target("sub", "deep"),
        target("root", "deep"),
        target("main", "lead"),
        target("sub", "lead"),
        target("sub", "dub2"),
        target("root", "bass"),
        target("sub", "dub"),
        target("sub", "dub"),
        target("root", "stray"),
    ]);
    let separated = |extra: Value| {
        let mut request = json!({"mode": "separated", "range": all, "sampleRate": 8000,
            "separatedOutputDir": "<files>/sep", "separatedTargets": targets});
        merge(&mut request, extra);
        request
    };
    let quick = |extra: Value| {
        let mut request = json!({"clipIds": ["b", "a"], "outputDir": "<files>/quick",
            "fileName": "<ProjectName> take.mp3"});
        merge(&mut request, extra);
        request
    };
    let defaults = || json!({"op": "defaults"});
    let plan = |request: Value| json!({"op": "plan", "request": request});
    let export = |request: Value| json!({"op": "export", "request": request});
    let quick_export = |request: Value| json!({"op": "quick", "request": request});
    let settings = |settings: Value| json!({"op": "settings", "settings": settings});
    let mp3 = json!({"format": "mp3", "mp3": {"mode": {"mode": "cbr", "bitrateKbps": 900},
                     "tags": {"title": " T ", "artist": null}}, "flac": {"compressionLevel": 99}});
    vec![
        defaults(),
        json!({"op": "project", "name": "My: song", "path": null}),
        defaults(),
        json!({"op": "project", "name": "x", "path": "<files>/$1 song 50%.hshp"}),
        // ── plans ──
        plan(project(json!({}))),
        plan(project(
            json!({"projectFileName": " a/b:<ProjectName>.FLAC ", "format": "mp3"}),
        )),
        plan(project(
            json!({"projectFileName": " %% ", "format": "flac"}),
        )),
        plan(project(
            json!({"projectOutputDir": "<ProjectFolder>/<ProjectName>/", "projectFileName": "x.y"}),
        )),
        plan(project(
            json!({"projectOutputDir": " ", "projectOutputPath": "<files>/p.ogg"}),
        )),
        plan(project(json!({"projectOutputDir": null}))),
        plan(separated(json!({}))),
        plan(separated(json!({"separatedNamePattern":
            "<TrackType>/../<TrackName>\\<ProjectName>-<TrackIndex>-<TrackId>"}))),
        plan(separated(
            json!({"separatedNamePattern": "same.wav", "format": "flac"}),
        )),
        plan(separated(
            json!({"separatedNamePattern": "/<TrackType>/same"}),
        )),
        plan(separated(json!({"separatedNamePattern": " ?/. "}))),
        plan(separated(json!({"separatedTargets": []}))),
        plan(separated(
            json!({"separatedTargets": [target("sub", "nobody")]}),
        )),
        plan(separated(json!({"separatedOutputDir": "  "}))),
        // ── project exports ──
        export(project(json!({}))),
        defaults(),
        export(project(json!({}))),
        plan(project(json!({}))),
        export(project(
            json!({"skipExistingPaths": ["<files>\\project\\$1 song 50%.wav"]}),
        )),
        export(project(
            json!({"overwriteExistingPaths": ["<files>/project/$1 song 50%.wav"],
                              "bitDepth": 16, "sampleRate": 1234}),
        )),
        export(project(
            json!({"projectFileName": "part", "bitDepth": 24, "encoder": null,
            "range": {"kind": "custom", "startSec": 0.1, "endSec": 0.35}}),
        )),
        export(project(json!({"projectFileName": "tail",
            "encoder": {"channelMode": "mono", "wav": {"bitDepth": "i16"}},
            "range": {"kind": "custom", "startSec": 0.6, "endSec": 99.0}}))),
        export(project(
            json!({"range": {"kind": "custom", "startSec": 0.5, "endSec": 0.5}}),
        )),
        export(project(
            json!({"range": {"kind": "custom", "startSec": 5.0}}),
        )),
        export(project(
            json!({"projectFileName": "enc", "encoder": mp3, "sampleRate": 44100}),
        )),
        defaults(),
        export(project(
            json!({"projectFileName": "rate", "format": "mp3", "sampleRate": 96000}),
        )),
        export(project(json!({"projectOutputDir": null}))),
        export(project(
            json!({"projectOutputDir": null, "projectOutputPath": " <files>/new/p.ogg "}),
        )),
        // ── stored settings with odd values ──
        settings(
            json!({"projectOutputDir": " ", "projectFileName": " x ", "sampleRate": 7,
            "bitDepth": 8, "format": " MP3 ", "channelMode": "quad", "dither": "TPDF",
            "mp3Mode": "Cbr", "mp3BitrateKbps": 1, "flacBitDepth": " I16", "flacCompressionLevel": 200}),
        ),
        defaults(),
        settings(
            json!({"mp3Mode": "vbr", "mp3VbrQualityIndex": 77, "format": "ogg", "bitDepth": 24,
            "mp3Tags": {"title": "t"}}),
        ),
        defaults(),
        // The format alone: everything else from the settings.
        export(project(
            json!({"projectFileName": "stored", "format": "wav", "bitDepth": 16}),
        )),
        // ── separated exports ──
        json!({"op": "file", "path": "<files>/sep/1_Dub.wav"}),
        json!({"op": "file", "path": "<files>/sep/3_Dub.wav"}),
        export(separated(json!({}))),
        export(separated(
            json!({"skipExistingPaths": ["<files>/sep/1_Dub.wav"],
            "separatedOutputDir": "<ProjectFolder>/sep",
            "separatedNamePattern": "<ExportIndex>_<TrackName>",
            "overwriteExistingPaths": ["<files>/sep/0_$& 100%.wav"],
            "separatedTargets": [target("root", "bass"), target("sub", "dub2")]}),
        )),
        export(separated(
            json!({"separatedTargets": [target("root", "hushed")],
                                "separatedNamePattern": "quiet"}),
        )),
        export(separated(json!({"separatedOutputDir": null}))),
        export(separated(json!({"separatedTargets": []}))),
        export(separated(
            json!({"separatedTargets": [target("root", "nobody")]}),
        )),
        // ── quick export ──
        settings(json!({"sampleRate": 96000, "format": "wav", "projectFileName": "kept"})),
        quick_export(quick(json!({}))),
        quick_export(quick(
            json!({"format": "mp3", "fileName": " <ProjectName>/b.flac "}),
        )),
        quick_export(quick(json!({"clipIds": ["c"], "fileName": "?"}))),
        quick_export(quick(json!({"outputDir": " "}))),
        quick_export(quick(json!({"fileName": ""}))),
        quick_export(quick(json!({"clipIds": []}))),
        quick_export(quick(json!({"clipIds": ["zz"]}))),
        // ── the older save commands ──
        json!({"op": "save_synthesized", "path": "<files>/project/synth.wav"}),
        json!({"op": "save_separated", "dir": "<files>/old"}),
    ]
}

fn merge(request: &mut Value, extra: Value) {
    let Value::Object(extra) = extra else {
        panic!("not an object")
    };
    request.as_object_mut().unwrap().extend(extra);
}

fn run(state: &AppState, op: &Value) -> Value {
    let config_dir = state.config_dir.get().unwrap();
    let text = |key: &str| op[key].as_str().unwrap().to_string();
    match op["op"].as_str().unwrap() {
        "project" => {
            let mut project = state.project.lock_or_recover();
            project.name = text("name");
            project.path = op["path"].as_str().map(str::to_string);
            Value::Null
        }
        "settings" => {
            let settings = serde_json::from_value(op["settings"].clone()).unwrap();
            config::save_export_settings(config_dir, &settings);
            Value::Null
        }
        "file" => {
            let path = PathBuf::from(text("path"));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"old").unwrap();
            Value::Null
        }
        "defaults" => {
            let mut reply = serde_json::to_value(get_export_audio_defaults(state)).unwrap();
            // The documents folder of this machine.
            reply.as_object_mut().unwrap().remove("documentsDir");
            reply
        }
        "plan" => {
            let request = serde_json::from_value(op["request"].clone()).unwrap();
            serde_json::to_value(preview_export_audio_plan(state, request)).unwrap()
        }
        "export" => export_audio_advanced(
            state,
            serde_json::from_value(op["request"].clone()).unwrap(),
        ),
        "quick" => quick_export_selected_clips(
            state,
            serde_json::from_value(op["request"].clone()).unwrap(),
        ),
        "save_synthesized" => save_synthesized(state, text("path")),
        "save_separated" => save_separated(state, text("dir")),
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn export_trace_matches_fixture() {
    let files = fixtures_dir().join("ts-port/export/files");
    let _ = fs::remove_dir_all(&files);
    let state = AppState::default();
    state.config_dir.set(files.join("config")).unwrap();
    fs::create_dir_all(files.join("config")).unwrap();
    let mut tl: TimelineState = serde_json::from_value(absolute(&timeline())).unwrap();
    tl.normalize_clip_takes();
    *state.timeline.lock_or_recover() = tl;

    let names = Names::default();
    let script = script();
    let mut last = Value::Null;
    let trace: Vec<Value> = script
        .iter()
        .map(|op| {
            let result = run(&state, &absolute(op));
            let stored = config::load_export_settings(state.config_dir.get().unwrap());
            let stored = serde_json::to_value(stored).unwrap();
            let shown = if stored == last {
                Value::Null
            } else {
                stored.clone()
            };
            last = stored;
            json!({"result": names.rename(result), "settings": names.rename(shown)})
        })
        .collect();
    check_fixture(
        "export-trace.json",
        &json!({"timeline": timeline(), "script": script, "trace": trace}),
    );
}
