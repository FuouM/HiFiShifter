//! Parameter frame commands, replayed by the TypeScript port (stage D2c-1): `get_param_frames`,
//! `set_param_frames_with_present`, `restore_param_frames`, `get_static_param` and
//! `set_static_param` on the `v4-midi-legacy` project through a plain timeline host (the
//! standalone app's array semantics, no plugin authority).
//!
//! Every step records the call's result (curves as f64, so both sides print them the same),
//! the history operations and dirty marks it caused, and the blake3 hash of the whole state.
//!
//! What waits for stage F is kept out: a pitch read with compose on (it assembles the original
//! line) and dyn reads (they assemble the baseline). A dyn write still assembles the baseline
//! here; the test puts the root's `dyn_orig*` fields back after it, as the TS port leaves them.
//! `pitch_edit_backend_available` depends on the engines the build has and is not recorded.
//!
//! The TS test (`frontend/src/tsBackend/kernel/paramFrames.parity.test.ts`) replays the script
//! from the same file and must produce the same results and hashes.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_param_frames`.

mod ts_port_support;

use hifishifter_kernel::editor::params::{
    get_param_frames, get_static_param, restore_param_frames, set_param_frames_with_present,
    set_static_param,
};
use hifishifter_kernel::editor::ParamHost;
use hifishifter_kernel::state::{HistoryOp, TimelineState};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::Mutex;
use ts_port_support::{check_trace, seed, Names};

struct Host {
    timeline: Mutex<TimelineState>,
    ops: RefCell<Vec<String>>,
    dirty: RefCell<u64>,
    /// The app's `param_curve_revision`: a checkpoint (`bump_timeline_version`) and a dirty
    /// mark each advance it.
    revision: RefCell<u64>,
}

impl ParamHost for Host {
    fn timeline(&self) -> &Mutex<TimelineState> {
        &self.timeline
    }
    fn checkpoint_timeline(&self, _timeline: &TimelineState, operation: HistoryOp) {
        let key = match operation {
            HistoryOp::ParamCurve => "param_curve",
            HistoryOp::ParamRestore => "param_restore",
            HistoryOp::ParamStatic => "param_static",
            other => panic!("unexpected history op {other:?}"),
        };
        self.ops.borrow_mut().push(key.to_string());
        *self.revision.borrow_mut() += 1;
    }
    fn mark_dirty(&self) {
        *self.dirty.borrow_mut() += 1;
        *self.revision.borrow_mut() += 1;
    }
    fn publish_timeline(&self, _timeline: TimelineState) {}
    fn authority_revision(&self) -> u64 {
        *self.revision.borrow()
    }
}

/// `"nan"`, `"inf"` and `"-inf"` stand for the values JSON cannot hold.
fn float(v: &Value) -> f32 {
    match v.as_str() {
        Some("nan") => f32::NAN,
        Some("inf") => f32::INFINITY,
        Some("-inf") => f32::NEG_INFINITY,
        _ => v.as_f64().unwrap() as f32,
    }
}

fn script() -> Vec<Value> {
    vec![
        // ── reads of the seed ──
        json!({"op": "get", "track": "track_bus", "param": "volume", "start": 0, "count": 4}),
        json!({"op": "get", "track": "track_vox", "param": "hifigan_volume", "start": 0,
               "count": 3, "binary": true}),
        json!({"op": "get", "track": "track_ref", "param": "hifigan_tension", "start": 1,
               "count": 3, "stride": 2}),
        json!({"op": "get", "track": "track_ref", "param": "tension", "start": 0, "count": 3}),
        json!({"op": "get", "track": "track_ref", "param": "pitch", "start": 0, "count": 3}),
        json!({"op": "get", "track": "track_bus", "param": "pitch", "start": 0, "count": 3}),
        json!({"op": "get", "track": "missing", "param": "volume", "start": 5, "count": 3}),
        json!({"op": "get", "track": "track_orphan", "param": "breath_gain", "start": 0,
               "count": 2}),
        json!({"op": "get", "track": "track_vox2", "param": "breath_gain", "start": 0,
               "count": 2, "sentinel": true}),
        // ── writes ──
        json!({"op": "set", "track": "track_vox", "param": "volume", "start": 2,
               "values": [0.5, 3.0, -1.0, "nan", 1.25]}),
        json!({"op": "get", "track": "track_bus", "param": "volume", "start": 0, "count": 8}),
        json!({"op": "set", "track": "track_bus", "param": "volume", "start": 0,
               "values": [0.1, 0.2, 0.3], "present": [true, false], "checkpoint": false}),
        json!({"op": "set", "track": "track_ref", "param": "tension", "start": 0,
               "values": [50.0, 150.0, -250.0, 7.0]}),
        json!({"op": "set", "track": "track_ref", "param": "tension", "start": 0,
               "values": [12.5, "inf"]}),
        json!({"op": "get", "track": "track_ref", "param": "tension", "start": 0, "count": 4,
               "binary": true}),
        json!({"op": "set", "track": "track_ref", "param": "pitch", "start": 0,
               "values": [0.0, 200.0, 0.5]}),
        json!({"op": "get", "track": "track_ref", "param": "pitch", "start": 0, "count": 3}),
        json!({"op": "set", "track": "track_bus", "param": "pitch", "start": 1,
               "values": [0.0, 0.0, 0.0, 0.0, 0.0]}),
        json!({"op": "set", "track": "track_bus", "param": "pitch", "start": 1,
               "values": [64.0], "present": [false]}),
        json!({"op": "set", "track": "track_vox", "param": "dyn", "start": 1,
               "values": [0.5, -0.3, 1.5, "nan"], "present": [true, true, true, true]}),
        json!({"op": "set", "track": "track_vox", "param": "dyn", "start": 3,
               "values": [0.25, 0.75], "present": [false, true]}),
        json!({"op": "set", "track": "track_vox", "param": "breath_gain", "start": 1,
               "values": [0.5]}),
        json!({"op": "set", "track": "track_ref", "param": "breath_gain", "start": 2,
               "values": [0.5]}),
        json!({"op": "set", "track": "track_bus",
               "param": "child_formant_offset_cents@track_vox", "start": 0,
               "values": [3000.0, -2500.0, 100.0]}),
        json!({"op": "set", "track": "track_bus",
               "param": "child_pitch_offset_cents@track_vox", "start": 2,
               "values": [3000.0]}),
        json!({"op": "set", "track": "track_ref",
               "param": "child_formant_offset_cents@track_orphan", "start": 1,
               "values": [5000.0], "present": [false]}),
        json!({"op": "get", "track": "track_bus",
               "param": "child_formant_offset_cents@track_vox", "start": 0, "count": 4}),
        json!({"op": "get", "track": "track_bus", "param": "child_pitch_offset_cents@track_vox",
               "start": 0, "count": 4, "stride": 3}),
        // An offset name without a track id is an ordinary curve: no formant clamp.
        json!({"op": "set", "track": "track_ref", "param": "child_formant_offset_cents@",
               "start": 0, "values": [5000.0]}),
        // "Edited" means more than 1e-6 (f32) away from the default.
        json!({"op": "set", "track": "track_ref", "param": "volume", "start": 0,
               "values": [1.0000001, 0.999999, 1.0]}),
        json!({"op": "get", "track": "track_ref", "param": "volume", "start": 0, "count": 3,
               "stride": 0}),
        // Pitch and tension never grow: a write past their end is dropped.
        json!({"op": "set", "track": "track_ref", "param": "tension", "start": 1000000,
               "values": [5.0]}),
        json!({"op": "set", "track": "track_vox", "param": "hifigan_volume", "start": 0,
               "values": [3.0, -1.0]}),
        // A zero-frame restore still restores one frame.
        json!({"op": "restore", "track": "track_ref", "param": "tension", "start": 0,
               "count": 0}),
        json!({"op": "set", "track": "missing", "param": "volume", "start": 0,
               "values": [1.0]}),
        // A track that does not exist is its own root: a read takes NSF-HiFiGAN's tables (the
        // algorithm's default), a write WORLD's.
        json!({"op": "get", "track": "ghost", "param": "breath_gain", "start": 0, "count": 3}),
        json!({"op": "set", "track": "ghost", "param": "breath_gain", "start": 1,
               "values": [0.5, 0.25], "present": [true, false]}),
        json!({"op": "get", "track": "ghost", "param": "breath_gain", "start": 0, "count": 4}),
        json!({"op": "restore", "track": "ghost", "param": "breath_gain", "start": 1,
               "count": 1}),
        json!({"op": "get", "track": "ghost", "param": "breath_gain", "start": 0, "count": 4}),
        // ── restores ──
        json!({"op": "restore", "track": "track_ref", "param": "tension", "start": 1,
               "count": 2}),
        json!({"op": "restore", "track": "track_vox", "param": "dyn", "start": 0, "count": 3}),
        json!({"op": "restore", "track": "track_vox", "param": "volume", "start": 3,
               "count": 100, "checkpoint": false}),
        json!({"op": "restore", "track": "track_bus",
               "param": "child_formant_offset_cents@track_vox", "start": 1, "count": 1}),
        json!({"op": "restore", "track": "track_vox", "param": "breath_gain", "start": 0,
               "count": 5}),
        json!({"op": "restore", "track": "track_ref", "param": "pitch", "start": 0,
               "count": 2}),
        json!({"op": "restore", "track": "track_bus", "param": "pitch", "start": 0,
               "count": 2}),
        json!({"op": "restore", "track": "missing", "param": "pitch", "start": 0, "count": 2}),
        json!({"op": "get", "track": "track_bus", "param": "volume", "start": 0, "count": 8}),
        // ── static parameters ──
        json!({"op": "static_get", "track": "track_ref", "param": "formant"}),
        json!({"op": "static_get", "track": "track_vox", "param": "synth_mode"}),
        json!({"op": "static_set", "track": "track_vox", "param": "synth_mode", "value": 2.0}),
        json!({"op": "static_get", "track": "track_bus", "param": "synth_mode"}),
        json!({"op": "static_set", "track": "track_ref", "param": "formant", "value": -0.5,
               "checkpoint": false}),
        json!({"op": "static_set", "track": "missing", "param": "formant", "value": 1.0}),
        json!({"op": "static_get", "track": "missing", "param": "formant"}),
    ]
}

/// The payload as JSON, with the curves widened to f64.
fn frames_value(payload: &hifishifter_kernel::models::ParamFramesPayload) -> Value {
    let mut value = serde_json::to_value(payload).unwrap();
    let wide = |v: &[f32]| v.iter().map(|x| *x as f64).collect::<Vec<_>>();
    value["orig"] = json!(wide(&payload.orig));
    value["edit"] = json!(wide(&payload.edit));
    value
        .as_object_mut()
        .unwrap()
        .remove("pitch_edit_backend_available");
    value
}

fn run(host: &Host, names: &Names, op: &Value) -> Value {
    let track = names.id(op["track"].as_str().unwrap());
    let param = op["param"].as_str().unwrap().to_string();
    let start = || op["start"].as_u64().unwrap() as u32;
    let checkpoint = op["checkpoint"].as_bool();
    match op["op"].as_str().unwrap() {
        "get" => frames_value(&get_param_frames(
            host,
            track,
            param,
            start(),
            op["count"].as_u64().unwrap() as u32,
            op["stride"].as_u64().map(|s| s as u32),
            op["binary"].as_bool(),
            op["sentinel"].as_bool(),
        )),
        "set" => {
            let values = op["values"].as_array().unwrap().iter().map(float).collect();
            let present = op["present"]
                .as_array()
                .map(|p| p.iter().map(|b| b.as_bool().unwrap()).collect::<Vec<_>>());
            // The dyn baseline is stage F: keep the root's as it was.
            let root = host.timeline.lock().unwrap().resolve_root_track_id(&track);
            let baseline = |tl: &TimelineState| {
                root.as_ref()
                    .and_then(|r| tl.params_by_root_track.get(r))
                    .map(|e| {
                        (
                            e.dyn_orig.clone(),
                            e.dyn_orig_key.clone(),
                            e.dyn_orig_source_key.clone(),
                        )
                    })
            };
            let before = baseline(&host.timeline.lock().unwrap());
            let result = set_param_frames_with_present(
                host,
                track,
                param,
                start(),
                values,
                present,
                checkpoint,
            );
            let mut tl = host.timeline.lock().unwrap();
            if let (Some(root), Some(entry)) = (root, before) {
                let e = tl.params_by_root_track.get_mut(&root).unwrap();
                (e.dyn_orig, e.dyn_orig_key, e.dyn_orig_source_key) = entry;
            }
            result
        }
        "restore" => restore_param_frames(
            host,
            track,
            param,
            start(),
            op["count"].as_u64().unwrap() as u32,
            checkpoint,
        ),
        "static_get" => serde_json::to_value(get_static_param(host, track, param)).unwrap(),
        "static_set" => set_static_param(
            host,
            track,
            param,
            op["value"].as_f64().unwrap(),
            checkpoint,
        ),
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn param_frames_match_fixture() {
    let host = Host {
        timeline: Mutex::new(TimelineState::default()),
        ops: RefCell::new(Vec::new()),
        dirty: RefCell::new(0),
        revision: RefCell::new(0),
    };
    let host = &host;
    check_trace(
        "param-frames-trace.json",
        script(),
        seed(),
        |tl, names, op| {
            *host.timeline.lock().unwrap() = std::mem::take(tl);
            host.ops.borrow_mut().clear();
            let dirty_before = *host.dirty.borrow();
            let result = run(host, names, op);
            *tl = std::mem::take(&mut *host.timeline.lock().unwrap());
            json!({
                "result": result,
                "history": *host.ops.borrow(),
                "dirty": *host.dirty.borrow() - dirty_before,
            })
        },
        |_, _| Value::Null,
    );
}
