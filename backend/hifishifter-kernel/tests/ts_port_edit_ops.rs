//! Track, take and MIDI-take edit operations, replayed by the TypeScript port (stage D).
//!
//! The `v4-midi-legacy` project fixture (a track tree with an orphan, MIDI takes, a
//! multi-take audio clip, a loop take) is opened the way `open_project` does it and a fixed
//! script of edits runs on it through the kernel's `TimelineState` / `Clip` methods (the
//! pure part of the app's edit commands). After every step the test records what the op
//! returned, a short summary of the tracks and clips (null when it equals the previous
//! step's), and the blake3 hash of the whole state
//! (`serde_json::to_value` of the timeline plus the clip projection serde skips, written
//! compactly). New ids are random, so every id the ops create is renamed `track#N`,
//! `clip#N` or `take#N` in order of first appearance (tracks, then clips and their takes,
//! in vector order); script arguments name them the same way.
//!
//! The TS test (`frontend/src/tsBackend/kernel/editOps.parity.test.ts`) replays the script
//! from the same file with its port and must produce the same trace.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_edit_ops`.

use hifishifter_kernel::editor::edit_ops::preview_patch_from_wire;
use hifishifter_kernel::project::{finalize_timeline_for_session, load_project_file};
use hifishifter_kernel::state::{
    new_id, Clip, PitchAnalysisAlgo, PitchSourceUpdate, TimelineState, TrackTreeNode,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn fixture_path() -> PathBuf {
    fixtures_dir().join("ts-port/edit-ops-trace.json")
}

/// The seed: `v4-midi-legacy` as `open_project` hands it to the session.
fn seed() -> TimelineState {
    hifishifter_kernel::config::set_loop_new_clips_default(true);
    let path = fixtures_dir().join("projects/v4-midi-legacy.json");
    let bytes = std::fs::read(&path).unwrap();
    let pf = load_project_file(&bytes).unwrap();
    finalize_timeline_for_session(pf.timeline, &path, pf.version).0
}

fn script() -> Vec<Value> {
    vec![
        // ── tracks ──
        json!({"op": "add_track", "name": "Lead", "parent": null, "index": null}),
        json!({"op": "add_track", "name": null, "parent": "track_bus", "index": 0}),
        json!({"op": "add_track_tree", "insert_index": 1, "nodes": [
            {"name": "Folder"},
            {"name": "A", "parentIndex": 0},
            {"name": "B", "parentIndex": 0},
            {"name": "Late parent", "parentIndex": 5},
            {"name": "Root2"},
        ]}),
        json!({"op": "duplicate_track", "track": "track_bus"}),
        json!({"op": "duplicate_track", "track": "track_vox"}),
        json!({"op": "duplicate_track", "track": "missing"}),
        json!({"op": "duplicate_track_to", "track": "track_ref", "parent": "track_bus", "index": 1}),
        json!({"op": "move_track", "track": "track_vox2", "index": 0, "parent": null}),
        // A cycle, a missing parent and the track itself as parent are refused.
        json!({"op": "move_track", "track": "track_bus", "index": 0, "parent": "track_vox"}),
        json!({"op": "move_track", "track": "track_ref", "index": 0, "parent": "gone"}),
        json!({"op": "move_track", "track": "track_ref", "index": 0, "parent": "track_ref"}),
        json!({"op": "move_track", "track": "track_orphan", "index": 99, "parent": "track_bus"}),
        json!({"op": "set_track_state", "track": "track_vox", "muted": true, "solo": null,
               "volume": 40.0, "compose_enabled": true, "algo": "vslib",
               "color": "#123456", "name": "  Vox  "}),
        json!({"op": "set_track_state", "track": "track_ref", "muted": null, "solo": true,
               "volume": -1.0, "compose_enabled": null, "algo": "bogus",
               "color": null, "name": "   "}),
        json!({"op": "set_track_state", "track": "missing", "muted": true, "solo": null,
               "volume": null, "compose_enabled": null, "algo": null, "color": null, "name": null}),
        json!({"op": "select_track", "track": "track_ref"}),
        json!({"op": "select_track", "track": "missing"}),
        json!({"op": "set_project_length", "sec": 2.0}),
        json!({"op": "set_project_length", "sec": 61.5}),
        // ── takes ──
        json!({"op": "select_clip", "clip": "clip_audio"}),
        json!({"op": "switch_take", "clip": "clip_audio", "take": "take_b"}),
        json!({"op": "switch_take", "clip": "clip_audio", "take": "missing"}),
        json!({"op": "cycle_takes", "clip": "clip_bend", "direction": -1}),
        json!({"op": "cycle_takes", "clip": "clip_ref", "direction": 1}),
        json!({"op": "duplicate_take", "clip": "clip_audio", "take": "take_a"}),
        json!({"op": "rename_take", "clip": "clip_audio", "take": "take#1", "name": "  Comp  "}),
        json!({"op": "remove_take", "clip": "clip_audio", "take": "take_b"}),
        json!({"op": "remove_take", "clip": "clip_ref", "take": "missing"}),
        json!({"op": "set_take_reversed", "clip": "clip_audio", "take": "take_a", "reversed": false}),
        json!({"op": "set_take_reversed", "clip": "clip_loop", "take": "take_loop", "reversed": true}),
        json!({"op": "set_take_reversed", "clip": "clip_audio", "take": "take#1", "reversed": true}),
        json!({"op": "set_take_channel_mode", "clip": "clip_audio", "take": "take_a", "mode": 2}),
        json!({"op": "set_take_channel_mode", "clip": "clip_loop", "take": "take_loop", "mode": 9}),
        // ── MIDI pitch source and preview ──
        json!({"op": "set_midi_pitch_source", "clip": "clip_bend", "take": "take_bend",
               "update": {"enabled": true, "keepIndices": [0]}}),
        json!({"op": "set_midi_pitch_source", "clip": "clip_bend", "take": null,
               "update": {"enabled": false, "expectedContentHash": "stale"}}),
        json!({"op": "set_midi_pitch_source", "clip": "clip_bend", "take": "take_bend",
               "update": {"keepIndices": [99]}}),
        json!({"op": "set_midi_pitch_source", "clip": "clip_audio", "take": null,
               "update": {"enabled": true}}),
        json!({"op": "set_midi_preview", "clip": "clip_bend", "take": null, "enabled": false,
               "gain_db": 30.0, "timbre": "saw", "polyphony": 500, "channels": 3}),
        json!({"op": "set_midi_preview", "clip": "clip_follow", "take": "", "enabled": true,
               "gain_db": null, "timbre": "organ", "polyphony": null, "channels": null}),
        // ── pack / explode / remove ──
        json!({"op": "pack", "clips": ["clip_ref", "clip_follow", "clip_audio", "missing"]}),
        json!({"op": "pack", "clips": ["clip_loop"]}),
        json!({"op": "explode", "clip": "clip#1"}),
        json!({"op": "explode", "clip": "clip_bend"}),
        json!({"op": "remove_clips", "clips": ["clip_bend", "clip#2"]}),
        json!({"op": "remove_track", "track": "track_bus"}),
        json!({"op": "remove_track", "track": "track#1"}),
    ]
}

// ── ids ─────────────────────────────────────────────────────────────────────────────────

/// Created ids (prefix + 32 hex digits) get stable names in order of first appearance.
#[derive(Default)]
struct Names {
    to_name: HashMap<String, String>,
    to_id: HashMap<String, String>,
    counts: HashMap<String, usize>,
}

impl Names {
    fn is_created(id: &str) -> Option<&str> {
        let (prefix, rest) = id.split_once('_')?;
        (rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_hexdigit())).then_some(prefix)
    }

    fn note(&mut self, id: &str) {
        let Some(prefix) = Self::is_created(id) else {
            return;
        };
        if self.to_name.contains_key(id) {
            return;
        }
        let n = self.counts.entry(prefix.to_string()).or_insert(0);
        *n += 1;
        let name = format!("{prefix}#{n}");
        self.to_name.insert(id.to_string(), name.clone());
        self.to_id.insert(name, id.to_string());
    }

    fn note_timeline(&mut self, tl: &TimelineState) {
        for track in &tl.tracks {
            self.note(&track.id);
        }
        for clip in &tl.clips {
            self.note(&clip.id);
            for take in &clip.takes {
                self.note(&take.id);
            }
        }
    }

    fn name(&self, id: &str) -> String {
        self.to_name
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    }

    fn id(&self, name: &str) -> String {
        self.to_id
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_string())
    }

    /// Renames every string (and object key) that is a created id, and replaces the
    /// checkout location in resolved media paths with `<fixtures>` (as `project_file_golden`).
    fn rename(&self, value: Value) -> Value {
        match value {
            Value::String(s) => {
                let dir = fixtures_dir().to_string_lossy().replace('\\', "/");
                let normalized = s.replace('\\', "/");
                if normalized.contains(&dir) {
                    Value::String(normalized.replace(&dir, "<fixtures>"))
                } else {
                    Value::String(self.name(&s))
                }
            }
            Value::Array(items) => {
                Value::Array(items.into_iter().map(|v| self.rename(v)).collect())
            }
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(k, v)| (self.name(&k), self.rename(v)))
                    .collect::<Map<_, _>>(),
            ),
            other => other,
        }
    }
}

// ── snapshots ───────────────────────────────────────────────────────────────────────────

/// The whole state: persisted fields plus the projection serde skips.
fn state_value(tl: &TimelineState) -> Value {
    let projections: Vec<Value> = tl
        .clips
        .iter()
        .map(|clip| {
            json!({
                "id": clip.id,
                "source_path": clip.source_path(),
                "duration_sec": clip.duration_sec(),
                "gain": clip.gain(),
                "muted": clip.muted,
                "source_start_sec": clip.source_start_sec(),
                "source_end_sec": clip.source_end_sec(),
                "playback_rate": clip.playback_rate(),
                "reversed": clip.reversed(),
                "channel_mode": clip.channel_mode(),
                "loop_enabled": clip.loop_enabled(),
                "midi_take": clip.midi_take(),
            })
        })
        .collect();
    json!({
        "timeline": serde_json::to_value(tl).unwrap(),
        "clip_projections": projections,
    })
}

/// What a reader of the fixture needs to follow the script.
fn summary(tl: &TimelineState, names: &Names, op: &str) -> Value {
    let n = |id: &str| names.name(id);
    let on = |id: &Option<String>| id.as_deref().map(n);
    let tracks = matches!(
        op,
        "add_track"
            | "add_track_tree"
            | "duplicate_track"
            | "duplicate_track_to"
            | "move_track"
            | "set_track_state"
            | "select_track"
            | "explode"
            | "remove_track"
    );
    let clips = !matches!(
        op,
        "add_track"
            | "add_track_tree"
            | "move_track"
            | "set_track_state"
            | "select_track"
            | "set_project_length"
    );
    json!({
        "tracks": tracks.then(|| tl.tracks.iter().map(|t| format!(
            "{} {:?} parent={} order={} muted={} solo={} volume={} compose={} algo={:?} color={}",
            n(&t.id), t.name, on(&t.parent_id).unwrap_or_else(|| "-".into()), t.order, t.muted, t.solo,
            t.volume, t.compose_enabled, t.pitch_analysis_algo, t.color,
        )).collect::<Vec<_>>()),
        "clips": clips.then(|| tl.clips.iter().map(|c| json!({
            "clip": format!(
                "{} track={} {:?} start={} length={} active={}",
                n(&c.id), n(&c.track_id), c.name, c.start_sec, c.length_sec,
                on(&c.active_take_id).unwrap_or_else(|| "-".into()),
            ),
            "takes": c.takes.iter().map(|t| format!(
                "{} {:?} src=[{}, {}] rate={} gain={} reversed={} loop={} chan={} midi={}",
                n(&t.id), t.name, t.source_start_sec, t.source_end_sec, t.playback_rate, t.gain,
                t.reversed, t.loop_enabled, t.channel_mode, t.midi_take.is_some(),
            )).collect::<Vec<_>>(),
        })).collect::<Vec<_>>()),
        "selected": [on(&tl.selected_track_id), on(&tl.selected_clip_id)],
        "project_sec": tl.project_sec,
        "next_track_order": tl.next_track_order,
    })
}

// ── the ops ─────────────────────────────────────────────────────────────────────────────

fn opt_str(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

fn ids(names: &Names, v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| names.id(x.as_str().unwrap()))
        .collect()
}

fn unit_or_error(r: Result<(), String>) -> Value {
    match r {
        Ok(()) => Value::Null,
        Err(e) => json!({ "error": e }),
    }
}

fn clip_mut<'a>(tl: &'a mut TimelineState, clip: &str) -> Option<&'a mut Clip> {
    tl.clips.iter_mut().find(|c| c.id == clip)
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    let id = |key: &str| names.id(op[key].as_str().unwrap());
    let opt_id = |key: &str| op[key].as_str().map(|s| names.id(s));
    match op["op"].as_str().unwrap() {
        "add_track" => json!(tl.add_track(
            opt_str(&op["name"]),
            opt_id("parent"),
            op["index"].as_u64().map(|i| i as usize),
        )),
        "add_track_tree" => {
            let nodes: Vec<TrackTreeNode> = serde_json::from_value(op["nodes"].clone()).unwrap();
            json!(tl.add_track_tree(&nodes, op["insert_index"].as_u64().map(|i| i as usize)))
        }
        "duplicate_track" => json!(tl.duplicate_track(&id("track"))),
        "duplicate_track_to" => json!(tl.duplicate_track_to(
            &id("track"),
            opt_id("parent"),
            op["index"].as_u64().unwrap() as usize,
        )),
        "move_track" => {
            tl.move_track(
                &id("track"),
                op["index"].as_u64().unwrap() as usize,
                opt_id("parent"),
            );
            Value::Null
        }
        "set_track_state" => {
            tl.set_track_state(
                &id("track"),
                op["muted"].as_bool(),
                op["solo"].as_bool(),
                op["volume"].as_f64().map(|v| v as f32),
                op["compose_enabled"].as_bool(),
                op["algo"].as_str().map(PitchAnalysisAlgo::from_id),
                opt_str(&op["color"]),
                opt_str(&op["name"]),
            );
            Value::Null
        }
        "select_track" => {
            tl.select_track(&id("track"));
            Value::Null
        }
        "set_project_length" => {
            tl.set_project_length(op["sec"].as_f64().unwrap());
            Value::Null
        }
        "select_clip" => {
            tl.select_clip(opt_id("clip"));
            Value::Null
        }
        "switch_take" => {
            let take = id("take");
            match clip_mut(tl, &id("clip")) {
                Some(clip) => unit_or_error(clip.switch_active_take(&take)),
                None => json!({"error": "clip not found"}),
            }
        }
        "cycle_takes" => {
            let direction = op["direction"].as_i64().unwrap() as i32;
            json!(clip_mut(tl, &id("clip")).is_some_and(|c| c.cycle_active_take(direction)))
        }
        // `duplicate_clip_take` (src-tauri `commands/timeline.rs`) around `Clip::add_take`.
        "duplicate_take" => {
            let take = id("take");
            let clip = clip_mut(tl, &id("clip")).unwrap();
            let mut copy = clip.take(&take).cloned().unwrap();
            copy.id = new_id("take");
            copy.name = if copy.name.trim().is_empty() {
                "Take Copy".to_string()
            } else {
                format!("{} Copy", copy.name)
            };
            json!(clip.add_take(copy))
        }
        "rename_take" => {
            let (take, name) = (id("take"), op["name"].as_str().unwrap().to_string());
            unit_or_error(clip_mut(tl, &id("clip")).unwrap().rename_take(&take, &name))
        }
        "remove_take" => {
            let take = id("take");
            unit_or_error(clip_mut(tl, &id("clip")).unwrap().remove_take(&take))
        }
        "set_take_reversed" => {
            match tl.set_clip_take_reversed(
                &id("clip"),
                &id("take"),
                op["reversed"].as_bool().unwrap(),
            ) {
                Ok(active) => json!(active),
                Err(e) => json!({"error": e}),
            }
        }
        "set_take_channel_mode" => match tl.set_clip_take_channel_mode(
            &id("clip"),
            &id("take"),
            op["mode"].as_i64().unwrap() as i32,
        ) {
            Ok(active) => json!(active),
            Err(e) => json!({"error": e}),
        },
        // `set_midi_pitch_source` (src-tauri `commands/midi.rs`): validate, then apply.
        "set_midi_pitch_source" => {
            let update: PitchSourceUpdate = serde_json::from_value(op["update"].clone()).unwrap();
            let (clip, take) = (id("clip"), opt_id("take"));
            let result = tl
                .validate_midi_pitch_source(&clip, take.as_deref(), &update)
                .and_then(|()| tl.set_midi_pitch_source(&clip, take.as_deref(), update));
            tl.sync_clip_takes_from_flat();
            unit_or_error(result)
        }
        "set_midi_preview" => {
            let patch = preview_patch_from_wire(
                op["enabled"].as_bool().unwrap(),
                op["gain_db"].as_f64().map(|v| v as f32),
                op["timbre"].as_str(),
                op["polyphony"].as_u64(),
                op["channels"].as_u64().map(|v| v as u16),
            );
            let take = opt_id("take");
            let result = tl.set_midi_preview_patch(&id("clip"), take.as_deref(), patch);
            tl.sync_clip_takes_from_flat();
            unit_or_error(result)
        }
        "pack" => json!(tl.pack_clips_into_takes(&ids(names, &op["clips"]))),
        "explode" => json!(tl.explode_clip_takes(&id("clip"))),
        "remove_clips" => {
            tl.remove_clips(&ids(names, &op["clips"]));
            Value::Null
        }
        "remove_track" => {
            tl.remove_track(&id("track"));
            Value::Null
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn edit_op_script_trace_matches_the_fixture() {
    let script = script();
    let mut tl = seed();
    let mut names = Names::default();
    names.note_timeline(&tl);
    let mut trace = Vec::new();
    let mut last_summary = Value::Null;
    for op in &script {
        let result = run(&mut tl, &names, op);
        names.note_timeline(&tl);
        let state = names.rename(state_value(&tl));
        let text = serde_json::to_string(&state).unwrap();
        // A summary equal to the previous step's is written as null.
        let summary = summary(&tl, &names, op["op"].as_str().unwrap());
        let shown = if summary == last_summary {
            Value::Null
        } else {
            summary.clone()
        };
        last_summary = summary;
        trace.push(json!({
            "result": names.rename(result),
            "summary": shown,
            "state_blake3": blake3::hash(text.as_bytes()).to_hex().to_string(),
        }));
    }
    let actual = json!({ "script": script, "trace": trace });
    let rendered = format!("{}\n", serde_json::to_string_pretty(&actual).unwrap());
    let path = fixture_path();
    if std::env::var("HFS_UPDATE_TS_PORT_FIXTURES").as_deref() == Ok("1") {
        std::fs::write(&path, &rendered).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(
        on_disk.replace("\r\n", "\n"),
        rendered,
        "the edit-op trace changed; if intended, regenerate with HFS_UPDATE_TS_PORT_FIXTURES=1 \
         and run the TS parity test"
    );
}
