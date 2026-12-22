//! Whole-root curve transforms, replayed by the TypeScript port (stage D2c-2):
//! `stretch_track_linked_params` (the "locked param curves" mapping after a clip stretch) and
//! `convert_mix_param` (volume <-> dyn with the same effective gain), on the `v4-midi-legacy`
//! project through a plain timeline host.
//!
//! The dyn baseline is analysis (stage F). A `baseline` step writes a chosen `dyn_orig` and
//! marks it current with the kernel's own key (`build_root_dyn_key`), so the conversion runs
//! against known values and the scheduler has nothing to do; the step records the key, which
//! the TS test writes back. `draw` and `pitch_orig` steps set curves directly.
//!
//! Every step records the result, the history operations and dirty marks, and the state hash.
//! The TS test (`frontend/src/tsBackend/kernel/paramTransforms.parity.test.ts`) replays the
//! script from the same file and must produce the same.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_param_transforms`.

mod ts_port_support;

use hifishifter_kernel::editor::params::{convert_mix_param, stretch_track_linked_params};
use hifishifter_kernel::editor::{ConvertRange, ParamHost};
use hifishifter_kernel::gain::GainScope;
use hifishifter_kernel::pitch_analysis::dyn_analysis::build_root_dyn_key;
use hifishifter_kernel::state::{HistoryOp, StretchLinkedRangeSec, TimelineState};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::Mutex;
use ts_port_support::{check_trace, draw, seed, Names};

struct Host {
    timeline: Mutex<TimelineState>,
    ops: RefCell<Vec<String>>,
    dirty: RefCell<u64>,
}

impl ParamHost for Host {
    fn timeline(&self) -> &Mutex<TimelineState> {
        &self.timeline
    }
    fn checkpoint_timeline(&self, _timeline: &TimelineState, operation: HistoryOp) {
        let key = match operation {
            HistoryOp::ParamCurve => "param_curve",
            HistoryOp::ParamStretch => "param_stretch",
            other => panic!("unexpected history op {other:?}"),
        };
        self.ops.borrow_mut().push(key.to_string());
    }
    fn mark_dirty(&self) {
        *self.dirty.borrow_mut() += 1;
    }
    fn publish_timeline(&self, _timeline: TimelineState) {}
}

/// `"nan"` stands for the value JSON cannot hold.
fn floats(v: &Value) -> Vec<f32> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| match x.as_str() {
            Some("nan") => f32::NAN,
            _ => x.as_f64().unwrap() as f32,
        })
        .collect()
}

fn ramp(from: f64, to: f64, n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| from + (to - from) * i as f64 / (n - 1) as f64)
        .collect()
}

fn mapping(old_start: f64, old_len: f64, new_start: f64, new_len: f64) -> Value {
    json!({"oldStartSec": old_start, "oldLengthSec": old_len,
           "newStartSec": new_start, "newLengthSec": new_len})
}

fn script() -> Vec<Value> {
    let mut pitch = ramp(60.0, 64.0, 24);
    for i in [5, 6, 13] {
        pitch[i] = 0.0;
    }
    vec![
        // ── curves under the stretched clips of track_bus (frames 100..124 = 0.5 s) ──
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 100,
               "values": pitch}),
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 110,
               "values": ["nan", -3.0]}),
        json!({"op": "pitch_orig", "root": "track_bus", "first": 90,
               "values": ramp(50.0, 55.0, 60)}),
        json!({"op": "draw", "root": "track_bus", "key": "tension_edit", "first": 100,
               "values": ramp(-50.0, 50.0, 24)}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:volume", "first": 100,
               "values": ramp(0.5, 1.5, 24)}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:dyn", "first": 100,
               "values": [0.2, 0.3, -1.0, -1.0, 0.6, -1.0, 0.8, 0.9, -1.0, 0.4, 0.5, -1.0]}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:breath_gain", "first": 104,
               "values": [0.25, 0.5, 0.75]}),
        // ── stretch ──
        // Longer, same start.
        json!({"op": "stretch", "track": "track_vox",
               "mappings": [mapping(0.5, 0.12, 0.5, 0.2)]}),
        // Shorter and moved: the old frames left behind go back to their reference values.
        json!({"op": "stretch", "track": "track_bus",
               "mappings": [mapping(0.5, 0.2, 0.55, 0.05)], "checkpoint": true}),
        // Two neighbours: a restore never erases the other's fresh values.
        json!({"op": "stretch", "track": "track_bus",
               "mappings": [mapping(0.0, 0.5, 0.0, 0.45), mapping(0.5, 0.2, 0.45, 0.3)]}),
        // Unchanged geometry, an empty list and an unedited pitch line.
        json!({"op": "stretch", "track": "track_bus",
               "mappings": [mapping(0.5, 0.2, 0.5, 0.2)]}),
        json!({"op": "stretch", "track": "track_bus", "mappings": [], "checkpoint": true}),
        json!({"op": "draw", "root": "track_ref", "key": "extra:volume", "first": 10,
               "values": [0.5, 0.6, 0.7]}),
        json!({"op": "stretch", "track": "track_ref",
               "mappings": [mapping(0.05, 0.015, 0.1, 0.03), mapping(-1.0, 0.0, 0.2, 0.001)]}),
        json!({"op": "stretch", "track": " ", "mappings": [mapping(0.0, 1.0, 0.0, 2.0)]}),
        // 3 frames onto 5: the middle frame falls exactly halfway (frac 0.5).
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 400,
               "values": [62.0, 0.0, 63.0]}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:dyn", "first": 400,
               "values": [0.5, -1.0, 0.25]}),
        json!({"op": "stretch", "track": "track_bus",
               "mappings": [mapping(2.0, 0.015, 2.0, 0.025)]}),
        // A new range nested in another: the restore must not reopen the outer one.
        json!({"op": "draw", "root": "track_bus", "key": "tension_edit", "first": 1000,
               "values": ramp(10.0, 90.0, 100)}),
        json!({"op": "stretch", "track": "track_bus",
               "mappings": [mapping(5.0, 0.5, 5.0, 0.3), mapping(5.75, 0.05, 5.05, 0.05)]}),
        // An unchanged clip over unedited pitch takes the original line nowhere: skipped.
        json!({"op": "pitch_orig", "root": "track_bus", "first": 600,
               "values": [70.0, 70.5, 71.0]}),
        json!({"op": "stretch", "track": "track_bus",
               "mappings": [mapping(3.0, 0.015, 3.0, 0.015)]}),
        // A start before 0 is clamped before the length is added.
        json!({"op": "draw", "root": "track_ref", "key": "tension_edit", "first": 0,
               "values": ramp(1.0, 40.0, 40)}),
        json!({"op": "stretch", "track": "track_ref",
               "mappings": [mapping(-0.5, 0.1, 0.3, 0.05)]}),
        // A flagged pitch line with no positive frame left is no longer user-modified.
        json!({"op": "draw", "root": "track_orphan", "key": "pitch_edit", "first": 0,
               "values": [0.0, 0.0]}),
        json!({"op": "stretch", "track": "track_orphan",
               "mappings": [mapping(0.0, 0.01, 0.0, 0.02)]}),
        // ── volume <-> dyn ──
        json!({"op": "baseline", "track": "track_bus", "first": 200,
               "values": [0.5, 0.0005, 0.0008, 0.00001, 0.2, "nan", -0.1, 0.0, 1.5, 0.05,
                          0.3, 0.3, 0.3, 0.3, 0.3, 0.3]}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:volume", "first": 200,
               "values": [0.5, 1.0, 2.0, 0.8, "nan", 1.0, 1.0, 1.0, 1.5, 0.0, 1.2, 1.2]}),
        json!({"op": "convert", "track": "track_vox", "from": "volume",
               "ranges": [{"startFrame": 200, "frameCount": 5},
                          {"startFrame": 205, "frameCount": 5}]}),
        json!({"op": "convert", "track": "track_bus", "from": "dyn",
               "ranges": [{"startFrame": 200, "frameCount": 3},
                          {"startFrame": 208, "frameCount": 0},
                          {"startFrame": 211, "frameCount": 4}]}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:dyn", "first": 212,
               "values": [0.0, 0.9, 0.0001, 2.0]}),
        json!({"op": "convert", "track": "track_bus", "from": "dyn",
               "ranges": [{"startFrame": 210, "frameCount": 6},
                          {"startFrame": 12795, "frameCount": 100}]}),
        json!({"op": "convert", "track": "track_bus", "from": "pan",
               "ranges": [{"startFrame": 200, "frameCount": 1}]}),
        json!({"op": "convert", "track": "track_bus", "from": "volume", "ranges": []}),
        json!({"op": "convert", "track": "", "from": "volume",
               "ranges": [{"startFrame": 0, "frameCount": 1}]}),
        // A root with no volume curve: frames convert to "follow original".
        // The legacy `hifigan_volume` is read when there is no `volume`; the writes start past
        // the end of both curves.
        json!({"op": "baseline", "track": "track_orphan", "first": 1, "values": [0.4, 0.4]}),
        json!({"op": "draw", "root": "track_orphan", "key": "extra:hifigan_volume", "first": 0,
               "values": [0.5, 0.5, 1.5]}),
        json!({"op": "convert", "track": "track_orphan", "from": "volume",
               "ranges": [{"startFrame": 1, "frameCount": 3}]}),
    ]
}

fn run(host: &Host, names: &Names, op: &Value) -> Value {
    let id = |k: &str| names.id(op[k].as_str().unwrap());
    match op["op"].as_str().unwrap() {
        "draw" => {
            let mut tl = host.timeline.lock().unwrap();
            let first = op["first"].as_u64().unwrap() as usize;
            draw(
                &mut tl,
                &id("root"),
                op["key"].as_str().unwrap(),
                first,
                &floats(&op["values"]),
            );
            Value::Null
        }
        "pitch_orig" => {
            let mut tl = host.timeline.lock().unwrap();
            let root = id("root");
            tl.ensure_params_for_root(&root);
            let entry = tl.params_by_root_track.get_mut(&root).unwrap();
            let first = op["first"].as_u64().unwrap() as usize;
            for (i, v) in floats(&op["values"]).into_iter().enumerate() {
                entry.pitch_orig[first + i] = v;
            }
            Value::Null
        }
        "baseline" => {
            let mut tl = host.timeline.lock().unwrap();
            let root = tl.resolve_root_track_id(&id("track")).unwrap();
            tl.ensure_params_for_root(&root);
            let target = tl.target_param_frames(tl.frame_period_ms());
            let key = build_root_dyn_key(&tl, &root, GainScope::AppOwned);
            let entry = tl.params_by_root_track.get_mut(&root).unwrap();
            entry.dyn_orig = vec![0.0; target];
            let first = op["first"].as_u64().unwrap() as usize;
            for (i, v) in floats(&op["values"]).into_iter().enumerate() {
                entry.dyn_orig[first + i] = v;
            }
            entry.dyn_orig_key = Some(key.clone());
            entry.dyn_orig_source_key = Some(key.clone());
            json!({ "key": key })
        }
        "stretch" => {
            let mappings: Vec<StretchLinkedRangeSec> =
                serde_json::from_value(op["mappings"].clone()).unwrap();
            stretch_track_linked_params(host, id("track"), mappings, op["checkpoint"].as_bool())
        }
        "convert" => {
            let ranges: Vec<ConvertRange> = op["ranges"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| serde_json::from_value(r.clone()).unwrap())
                .collect();
            convert_mix_param(
                host,
                id("track"),
                op["from"].as_str().unwrap().to_string(),
                ranges,
            )
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn param_transforms_match_fixture() {
    let host = Host {
        timeline: Mutex::new(TimelineState::default()),
        ops: RefCell::new(Vec::new()),
        dirty: RefCell::new(0),
    };
    let host = &host;
    check_trace(
        "param-transforms-trace.json",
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
