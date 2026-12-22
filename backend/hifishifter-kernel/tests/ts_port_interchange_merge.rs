//! The import merge, replayed by the TypeScript port (stage E4a): `merge_import` in its three
//! modes, `pitch_source_roots`, `tracks_with_pitch_offset`, and the paste target the app's
//! REAPER paste command derives from the timeline (copied here from
//! `src-tauri/src/commands/reaper_clipboard.rs`, which this crate can't reach).
//!
//! The `v4-midi-legacy` project is opened and a fixed script runs on it:
//! - `rpp` imports `fixtures/ts-port/reaper/project.rpp` (the stage E2 input) and merges it
//!   with `Replace`, as the project import command does;
//! - `paste` imports clipboard text at the derived target and merges it with `ReaperPaste`,
//!   enabling Compose on the roots with a pitch offset, as the paste command does;
//! - `params` merges literal per-root params in any mode;
//! - `select` moves the track selection and the playhead.
//!
//! Every step records its result and the blake3 hash of the whole state.
//!
//! The TS test (`frontend/src/tsBackend/kernel/interchange/merge.parity.test.ts`) replays the
//! script from the same file and must produce the same results and hashes.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_interchange_merge`.

mod ts_port_support;

use hifishifter_kernel::interchange::merge::{self, ParamsMerge};
use hifishifter_kernel::interchange::reaper::import::{import_reaper_clipboard, import_rpp};
use hifishifter_kernel::state::{TimelineState, TrackParamsState};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use ts_port_support::{check_trace, fixtures_dir, is_dashed_uuid, seed, Names};

const PASTE_ITEMS: &str = "<ITEM
POSITION 2
LENGTH 1.5
NAME \"vox\"
<SOURCE WAVE
FILE \"<fixtures>/ts-port/reaper/media/vox.wav\"
>
<PITCHENV
ACT 1 -1
PT 0 1.5 0
PT 1 -0.5 0
>
>
<ENVSEG PANENV2
SEG_RANGE 2 3.5 0 3
PT 2 0.5 0
PT 3 -0.25 0
>
<ENVSEG VOLENV2
SEG_RANGE 2 3.5 0 3
PT 2 0.25 0
>
TRACKSKIP 1 1
<ITEM
POSITION 2.5
LENGTH 1
<SOURCE MIDI
HASDATA 1 960 QN
E 0 90 3c 64
E 960 80 3c 00
>
>
";

const PASTE_TRACK: &str = "<TRACK
NAME pasted
<ITEM
POSITION 0.5
LENGTH 1
<SOURCE WAVE
FILE \"<fixtures>/ts-port/reaper/media/stereo.wav\"
>
<PITCHENV
ACT 1 -1
PT 0 2 0
>
>
>
";

fn script() -> Vec<Value> {
    vec![
        json!({"op": "params", "mode": "reaper_paste", "params": {
            "track_ref": {"pending_pitch_offset": null, "extra_curves": {
                "pan": [0.0, 0.0, 0.5, -0.25, 0.0], "volume": [1.0, 1.0, 1.0]}},
            "track_vox": {"extra_curves": {"volume": [1.0, 0.5, 0.75]}},
            "track_new": {"extra_curves": {"pan": [0.1]}}}}),
        json!({"op": "params", "mode": "vocalshifter_paste", "params": {
            "track_bus": {"pitch_edit": [70.0, 0.0, 71.0, -1.0, 72.5],
                          "pitch_edit_user_modified": true,
                          "extra_curves": {"dyn": [-1.0, 0.5, -1.0, 0.25], "breath_gain": [1.0, 0.0],
                                           "tension": [0.0, 0.0, 0.3]},
                          "extra_params": {"formant": 0.5, "x": 1.0}},
            "track_ref": {"pitch_edit": [60.0], "pitch_edit_user_modified": false,
                          "extra_curves": {"dyn": [0.5]}},
            "track_vs": {"pitch_edit": [61.0]}}}),
        json!({"op": "params", "mode": "reaper_paste", "params": {
            "track_new": {"extra_curves": {"breath_gain": [0.3]}}}}),
        json!({"op": "params", "mode": "vocalshifter_paste", "params": {
            "track_bus": {"pitch_edit": [80.0, 81.0, 0.0, 82.0], "pitch_edit_user_modified": true,
                          "extra_curves": {"volume": [1.0, 1.0, 0.2]}},
            "track_new": {"extra_curves": {"breath_gain": [1.0, 0.0]}}}}),
        json!({"op": "params", "mode": "replace", "params": {
            "track_vox2": {"extra_curves": {"pan": [0.3]}}}}),
        json!({"op": "rpp", "asPitchSource": false}),
        json!({"op": "select", "track": "track_vox", "playhead": 4.25}),
        json!({"op": "paste", "text": PASTE_ITEMS, "asPitchSource": false}),
        json!({"op": "select", "track": "track_gone", "playhead": 70.25}),
        json!({"op": "paste", "text": PASTE_ITEMS, "asPitchSource": true}),
        json!({"op": "select", "track": "track_vox", "playhead": 1.5}),
        json!({"op": "paste", "text": PASTE_TRACK, "asPitchSource": false}),
        json!({"op": "paste", "text": "", "asPitchSource": false}),
    ]
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    let mut roots: Vec<String> = tl.params_by_root_track.keys().map(|k| n(k)).collect();
    roots.sort();
    json!({
        "tracks": tl.tracks.iter().map(|t| format!(
            "{} '{}' parent={:?} order={} compose={}",
            n(&t.id), t.name, t.parent_id.as_deref().map(n), t.order, t.compose_enabled,
        )).collect::<Vec<_>>(),
        "clips": tl.clips.len(),
        "roots": roots,
        "project_sec": tl.project_sec,
    })
}

fn normalize_names(tl: &mut TimelineState) {
    for clip in &mut tl.clips {
        if clip.name.strip_prefix("MIDI ").is_some_and(is_dashed_uuid) {
            clip.name = "MIDI #auto".to_string();
        }
        for take in &mut clip.takes {
            if take.name.strip_prefix("MIDI ").is_some_and(is_dashed_uuid) {
                take.name = "MIDI #auto".to_string();
            }
        }
    }
}

fn sorted_roots(tl: &TimelineState) -> Vec<String> {
    let mut roots = merge::pitch_source_roots(tl);
    roots.sort();
    roots
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "params" => {
            let mode = match op["mode"].as_str().unwrap() {
                "replace" => ParamsMerge::Replace,
                "reaper_paste" => ParamsMerge::ReaperPaste,
                _ => ParamsMerge::VocalShifterPaste,
            };
            let params: BTreeMap<String, TrackParamsState> = op["params"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| {
                    let mut p: TrackParamsState = serde_json::from_value(v.clone()).unwrap();
                    if let Some(pending) = v.get("pending_pitch_offset") {
                        p.pending_pitch_offset = serde_json::from_value(pending.clone()).unwrap();
                    }
                    (names.id(k), p)
                })
                .collect();
            let compose = merge::tracks_with_pitch_offset(&params);
            merge::merge_import(tl, vec![], vec![], params, mode, &compose);
            json!({ "compose": compose })
        }
        "select" => {
            tl.selected_track_id = Some(names.id(op["track"].as_str().unwrap()));
            tl.playhead_sec = op["playhead"].as_f64().unwrap();
            Value::Null
        }
        "rpp" => {
            let path = fixtures_dir().join("ts-port/reaper/project.rpp");
            let mut result = import_rpp(&path, op["asPitchSource"].as_bool().unwrap()).unwrap();
            normalize_names(&mut result.timeline);
            let created: Vec<String> = result.timeline.clips.iter().map(|c| c.id.clone()).collect();
            merge::merge_import(
                tl,
                result.timeline.tracks,
                result.timeline.clips,
                result.timeline.params_by_root_track,
                ParamsMerge::Replace,
                &[],
            );
            json!({ "created": created.len(), "roots": sorted_roots(tl) })
        }
        "paste" => {
            // The target, as `paste_reaper_clipboard` derives it.
            let ordered: Vec<String> = tl.tracks.iter().map(|t| t.id.clone()).collect();
            let volumes: Vec<f32> = tl
                .tracks
                .iter()
                .map(|t| tl.effective_track_volume(&t.id))
                .collect();
            let sel_idx = tl
                .selected_track_id
                .as_ref()
                .and_then(|sel| ordered.iter().position(|id| id == sel))
                .unwrap_or(0);
            let next_track_order = tl
                .next_track_order
                .max(tl.tracks.iter().map(|t| t.order).max().unwrap_or(0) + 1);
            let dir = fixtures_dir().to_string_lossy().replace('\\', "/");
            let text = op["text"].as_str().unwrap().replace("<fixtures>", &dir);
            let result = import_reaper_clipboard(
                text.as_bytes(),
                tl.playhead_sec,
                sel_idx,
                &ordered,
                &volumes,
                tl.bpm,
                next_track_order,
                op["asPitchSource"].as_bool().unwrap(),
            );
            let mut result = match result {
                Ok(r) => r,
                Err(error) => return json!({ "error": error }),
            };
            normalize_names(&mut result.timeline);
            let compose = merge::tracks_with_pitch_offset(&result.timeline.params_by_root_track);
            let created = result.timeline.clips.len();
            merge::merge_import(
                tl,
                result.timeline.tracks,
                result.timeline.clips,
                result.timeline.params_by_root_track,
                ParamsMerge::ReaperPaste,
                &compose,
            );
            json!({
                "target": [sel_idx, next_track_order, volumes],
                "compose": compose,
                "created": created,
                "skipped": result.skipped_files,
                "roots": sorted_roots(tl),
            })
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn interchange_merge_trace_matches_fixture() {
    check_trace(
        "interchange-merge-trace.json",
        script(),
        seed(),
        run,
        summary,
    );
}
