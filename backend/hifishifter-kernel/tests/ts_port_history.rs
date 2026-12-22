//! The linear undo history, replayed by the TypeScript port.
//!
//! `editor::history::{checkpoint, jump}` and `param_selection_restore_for` are the pure part
//! of undo/redo that both hosts share. This test runs a fixed script of checkpoints, jumps and
//! selection notes through them and records the history after every step (positions, labels,
//! which records hold a snapshot, the notes each record carries, depths, what a jump returns).
//! The TS test (`frontend/src/tsBackend/kernel/history.parity.test.ts`) reads the script from
//! the same file, replays it with its port and must produce the same trace (steps marked
//! `"trace": false` are run but not recorded). Times are left out.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_history`.

use hifishifter_kernel::editor::history::{checkpoint, jump};
use hifishifter_kernel::state::{
    history_depths_of, HistoryJumpIntent, ParamSelectionStep, TimelineHistory, TimelineState,
};
use serde_json::{json, Value};
use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ts-port/history-trace.json")
}

/// A timeline told apart by its BPM: the snapshot a record holds is identified by it.
fn timeline(bpm: f64) -> TimelineState {
    TimelineState {
        bpm,
        ..TimelineState::default()
    }
}

fn script() -> Vec<Value> {
    let mut ops = vec![
        // First checkpoint creates the initial row from the live state.
        json!({"op": "checkpoint", "label": "add_clip", "bpm": 100.0, "notes": "n0"}),
        json!({"op": "checkpoint", "label": "move_clip", "bpm": 101.0, "notes": null}),
        json!({"op": "checkpoint", "label": "param_curve", "bpm": 102.0, "notes": "n2"}),
        json!({"op": "select", "before": [[0.0, 4.0]], "after": [[2.0, 8.0]]}),
        json!({"op": "checkpoint", "label": "param_curve", "bpm": 103.0, "notes": "n3"}),
        json!({"op": "select", "before": [], "after": [[10.0, 2.0]]}),
        // Undo twice, redo once, jump to the start, jump to the end.
        json!({"op": "jump", "target": 3, "intent": "undo", "bpm": 104.0, "notes": "live"}),
        json!({"op": "jump", "target": 2, "intent": "undo", "bpm": 103.0, "notes": "live2"}),
        json!({"op": "jump", "target": 3, "intent": "redo", "bpm": 102.0, "notes": null}),
        json!({"op": "jump", "target": 0, "intent": "jump", "bpm": 103.0, "notes": null}),
        json!({"op": "jump", "target": 4, "intent": "jump", "bpm": 100.0, "notes": null}),
        // No movement and out of range are refused.
        json!({"op": "jump", "target": 4, "intent": "jump", "bpm": 104.0, "notes": null}),
        json!({"op": "jump", "target": 9, "intent": "redo", "bpm": 104.0, "notes": null}),
        // A new step after an undo drops the redo branch and clears the reused slot's selection.
        json!({"op": "jump", "target": 2, "intent": "undo", "bpm": 104.0, "notes": null}),
        json!({"op": "checkpoint", "label": "edit_notes", "bpm": 102.0, "notes": "before-notes"}),
        json!({"op": "jump", "target": 2, "intent": "undo", "bpm": 102.0, "notes": "after-notes"}),
        json!({"op": "jump", "target": 3, "intent": "redo", "bpm": 102.0, "notes": null}),
    ];
    // Past the 100-step cap: the oldest records go and the position follows.
    for i in 0..100 {
        ops.push(json!({
            "op": "checkpoint",
            "label": "batch",
            "bpm": 200.0 + i as f64,
            "notes": if i % 7 == 0 { Value::from(format!("bulk{i}")) } else { Value::Null },
            // Only the last steps of the bulk part are traced (the file stays small).
            "trace": i >= 98,
        }));
    }
    ops.push(json!({"op": "jump", "target": 0, "intent": "jump", "bpm": 300.0, "notes": null}));
    ops.push(json!({"op": "jump", "target": 1, "intent": "redo", "bpm": 0.0, "notes": null}));
    ops
}

fn intent(raw: &str) -> HistoryJumpIntent {
    match raw {
        "undo" => HistoryJumpIntent::Undo,
        "redo" => HistoryJumpIntent::Redo,
        _ => HistoryJumpIntent::Jump,
    }
}

fn opt_notes(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

fn ranges(v: &Value) -> Vec<[f32; 2]> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| [r[0].as_f64().unwrap() as f32, r[1].as_f64().unwrap() as f32])
        .collect()
}

fn state_of(h: &TimelineHistory) -> Value {
    let (undo, redo) = history_depths_of(h);
    json!({
        "position": h.position,
        "undo_depth": undo,
        "redo_depth": redo,
        "records": h.records.iter().map(|r| json!({
            "label": r.label,
            "bpm": r.state.as_ref().map(|s| s.bpm),
            "notes": r.notes_markdown,
            "selection": r.param_selection.as_ref().map(|s| json!({
                "before": s.before, "after": s.after,
            })),
        })).collect::<Vec<_>>(),
    })
}

#[test]
fn history_script_trace_matches_the_fixture() {
    let script = script();
    let mut h = TimelineHistory::default();
    let mut trace = Vec::new();
    for op in &script {
        let result = match op["op"].as_str().unwrap() {
            "checkpoint" => {
                let notes = opt_notes(&op["notes"]);
                let evicted = checkpoint(
                    &mut h,
                    &timeline(op["bpm"].as_f64().unwrap()),
                    op["label"].as_str().unwrap().to_string(),
                    || notes.clone(),
                );
                json!({ "evicted": evicted })
            }
            "jump" => {
                let out = jump(
                    &mut h,
                    &timeline(op["bpm"].as_f64().unwrap()),
                    op["target"].as_u64().unwrap() as usize,
                    intent(op["intent"].as_str().unwrap()),
                    opt_notes(&op["notes"]),
                );
                match out {
                    None => Value::Null,
                    Some((state, notes, selection)) => json!({
                        "bpm": state.bpm, "notes": notes, "selection": selection,
                    }),
                }
            }
            "select" => {
                let position = h.position;
                h.records[position].param_selection = Some(ParamSelectionStep {
                    before: ranges(&op["before"]),
                    after: ranges(&op["after"]),
                });
                Value::Null
            }
            other => panic!("unknown op {other}"),
        };
        if op["trace"].as_bool() != Some(false) {
            trace.push(json!({ "result": result, "history": state_of(&h) }));
        }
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
        "the history trace changed; if intended, regenerate with HFS_UPDATE_TS_PORT_FIXTURES=1 \
         and run the TS parity test"
    );
}
