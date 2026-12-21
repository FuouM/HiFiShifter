//! The VocalShifter clipboard paste replayed by the TypeScript port (stage E5d): `.clb`
//! parameter lines into `pitch_edit` and the extra curves (whole, multi-range, legacy
//! windows; every parameter and the algorithms it applies to; the errors) and `.clb.vshp`
//! project pastes, on the `v4-midi-legacy` seed. The inputs are in
//! `tests/fixtures/ts-port/vocalshifter/` (`make_inputs.py`).
//!
//! The private paste functions are called with the fixture path; finding the newest file in
//! VocalShifter's temp folder is left to the TS unit tests. The channel import policy is off
//! (it decodes audio; the TS host provides it), and the seed's pitch-source clips are dropped
//! before the project pastes (their pitch assembly is stage F). Each step records the result,
//! the history depth and label, a short summary and the blake3 hash of the whole state. The TS
//! test (`frontend/src/tsBackend/kernel/interchange/vocalshifter/clb.parity.test.ts`) replays the
//! script. Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --lib
//! vocalshifter_clipboard::ts_port` from `backend/src-tauri`.

use super::super::param_selection_window::{ParamSelectionWindow, SelectionFrameRange};
use super::{paste_clb_pitch_data, paste_vsp_project};
use crate::state::{AppState, TimelineState};
use crate::ts_port_support::{check_trace, fixtures_dir, seed, Names};
use hifishifter_kernel::config::{self, ChannelImportPolicy};
use hifishifter_kernel::sync::MutexExt;
use serde_json::{json, Value};

fn script() -> Vec<Value> {
    let clb = |file: &str, window: Value, param: Value| json!({"op": "clb", "file": file, "window": window, "param": param});
    let ranges = |list: &[(u64, u64)]| json!({"ranges": list.iter().map(|(s, c)| json!({"startFrame": s, "frameCount": c})).collect::<Vec<_>>()});
    let legacy = |start: u64, max: Value| json!({"start": start, "max": max});
    vec![
        json!({"op": "select", "track": "track_vox2", "playhead": 0.0}),
        clb("pitch.clb", Value::Null, Value::Null),
        clb(
            "pitch.clb",
            ranges(&[(400, 5), (408, 3), (403, 4)]),
            json!("pitch"),
        ),
        clb("pitch.clb", legacy(600, json!(2)), json!("pitch")),
        clb("pitch.clb", legacy(700, Value::Null), json!("pitch")),
        clb("pitch.clb", ranges(&[(900, 0)]), json!("pitch")),
        clb("pitch.clb", Value::Null, json!("volume")),
        clb(
            "pitch.clb",
            legacy(1000, json!(50)),
            json!("hifigan_volume"),
        ),
        clb("pitch.clb", ranges(&[(1100, 8), (1112, 30)]), json!("pan")),
        clb("pitch.clb", Value::Null, json!("dyn")),
        clb("pitch.clb", Value::Null, json!("breathiness")),
        clb("pitch.clb", Value::Null, json!("formant_shift_cents")),
        json!({"op": "algo", "track": "track_bus", "algo": "vslib"}),
        clb("pitch.clb", Value::Null, json!("breathiness")),
        clb(
            "pitch.clb",
            legacy(1300, Value::Null),
            json!("formant_shift_cents"),
        ),
        clb("pitch.clb", Value::Null, json!("tension")),
        json!({"op": "algo", "track": "track_bus", "algo": "nsf_hifigan_onnx"}),
        clb("pitch.clb", Value::Null, json!("formant_shift_cents")),
        clb("pitch.clb", Value::Null, json!("breathiness")),
        json!({"op": "select", "track": null, "playhead": 0.0}),
        clb("pitch.clb", Value::Null, Value::Null),
        json!({"op": "select", "track": "nope", "playhead": 0.0}),
        clb("pitch.clb", Value::Null, Value::Null),
        json!({"op": "select", "track": "track_orphan", "playhead": 0.0}),
        clb("pitch.clb", legacy(5, json!(400)), Value::Null),
        clb("bad.clb", Value::Null, Value::Null),
        clb("empty.clb", Value::Null, Value::Null),
        clb("missing.clb", Value::Null, Value::Null),
        // Every project paste schedules pitch analysis on the roots holding a pitch-source
        // clip, and the app's scheduler assembles `pitch_orig` there (stage F): the seed's
        // MIDI pitch references go first.
        json!({"op": "drop_pitch_sources"}),
        json!({"op": "select", "track": "track_vox", "playhead": 1.5}),
        json!({"op": "vsp", "file": "clip_paste.vshp"}),
        json!({"op": "vsp", "file": "clip_none.vshp"}),
        json!({"op": "vsp", "file": "bad_magic.vshp"}),
        json!({"op": "vsp", "file": "missing.vshp"}),
    ]
}

fn window(v: &Value) -> ParamSelectionWindow {
    let usize_of = |v: &Value| v.as_u64().map(|n| n as usize);
    if v.is_null() {
        return ParamSelectionWindow::new(None, None, None);
    }
    if let Some(list) = v.get("ranges") {
        let ranges = list
            .as_array()
            .unwrap()
            .iter()
            .map(|r| SelectionFrameRange {
                start_frame: r["startFrame"].as_u64().unwrap() as usize,
                frame_count: r["frameCount"].as_u64().unwrap() as usize,
            })
            .collect();
        return ParamSelectionWindow::new(Some(ranges), None, None);
    }
    ParamSelectionWindow::new(None, usize_of(&v["start"]), usize_of(&v["max"]))
}

fn run(state: &AppState, tl: &mut TimelineState, op: &Value) -> Value {
    let dir = fixtures_dir().join("ts-port/vocalshifter");
    *state.timeline.lock_or_recover() = tl.clone();
    let result = match op["op"].as_str().unwrap() {
        "select" => {
            let mut live = state.timeline.lock_or_recover();
            live.selected_track_id = op["track"].as_str().map(str::to_string);
            live.playhead_sec = op["playhead"].as_f64().unwrap();
            Value::Null
        }
        "algo" => {
            let mut live = state.timeline.lock_or_recover();
            let algo = serde_json::from_value(op["algo"].clone()).unwrap();
            let id = op["track"].as_str().unwrap();
            live.tracks
                .iter_mut()
                .find(|t| t.id == id)
                .unwrap()
                .pitch_analysis_algo = algo;
            Value::Null
        }
        "drop_pitch_sources" => {
            state
                .timeline
                .lock_or_recover()
                .clips
                .retain(|c| !c.has_pitch_source());
            Value::Null
        }
        "clb" => paste_clb_pitch_data(
            state,
            &dir.join("clb").join(op["file"].as_str().unwrap()),
            &window(&op["window"]),
            op["param"].as_str(),
        ),
        "vsp" => {
            let out = paste_vsp_project(state, &dir.join(op["file"].as_str().unwrap()));
            if out.get("tracks").is_some() {
                json!({
                    "ok": out["ok"],
                    "created_clip_ids": out["created_clip_ids"],
                    "created_track_ids": out["created_track_ids"],
                    "skipped_files": out.get("skipped_files"),
                })
            } else {
                out
            }
        }
        other => panic!("unknown op {other}"),
    };
    *tl = state.timeline.lock_or_recover().clone();
    let history = state.timeline_history.lock_or_recover();
    json!({
        "result": result,
        "history": history.records.len(),
        "label": history.records.last().and_then(|r| r.label.clone()),
    })
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    let mut roots: Vec<String> = tl.params_by_root_track.keys().map(|k| n(k)).collect();
    roots.sort();
    json!({
        "tracks": tl.tracks.iter().map(|t| format!(
            "{} '{}' parent={} order={} compose={} algo={}",
            n(&t.id), t.name, t.parent_id.as_deref().map(n).unwrap_or_default(), t.order,
            t.compose_enabled, serde_json::to_value(&t.pitch_analysis_algo).unwrap(),
        )).collect::<Vec<_>>(),
        "clips": tl.clips.len(),
        "roots": roots,
        "selected": tl.selected_track_id.as_deref().map(n),
    })
}

#[test]
fn vocalshifter_clipboard_trace_matches_fixture() {
    let _guard = config::channel_policy_test_guard();
    let before = config::channel_import_policy();
    config::set_channel_import_policy(&ChannelImportPolicy {
        mode: "off".to_string(),
        ..before.clone()
    });
    let state = AppState::default();
    check_trace(
        "vocalshifter-clb-trace.json",
        script(),
        seed(),
        |tl, _names, op| run(&state, tl, op),
        summary,
    );
    config::set_channel_import_policy(&before);
}
