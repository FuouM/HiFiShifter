//! The VocalShifter clipboard importer, replayed by the TypeScript port (stage E4d):
//! `import_vsp_clipboard` on the synthetic projects of `fixtures/ts-port/vocalshifter/`
//! (written by `make_inputs.py`).
//!
//! `clip_items.vshp` has selected items on four VocalShifter tracks (one out of range, one
//! negative); the runs map them from different selected tracks over different existing track
//! lists, so the targets mix existing tracks and new ones. `clip_tracks.vshp` has no selected
//! item and falls back to its selected tracks, imported in place (a split track, a gap that
//! leaves NaN pitch frames, an empty selected track). `clip_none.vshp`, `minimal.vshp` and
//! `bad_magic.vshp` end in errors; `main.vshp` has one selected item.
//!
//! Each step replaces the timeline with the import result and records the skipped files, the
//! beats per bar, a short summary and the blake3 hash of the whole state. The TS test
//! (`frontend/src/tsBackend/kernel/interchange/vocalshifter/clipboard.parity.test.ts`) replays
//! the script and must produce the same results and hashes.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_vocalshifter_clipboard`.

mod ts_port_support;

use hifishifter_kernel::interchange::vocalshifter::import_vsp_clipboard;
use hifishifter_kernel::state::TimelineState;
use serde_json::{json, Value};
use ts_port_support::{check_trace, fixtures_dir, seed, Names};

fn script() -> Vec<Value> {
    let clip = |file: &str, playhead: f64, selected: usize, ordered: &[&str], next: i32| {
        json!({
            "op": "clipboard",
            "file": format!("ts-port/vocalshifter/{file}"),
            "playhead_sec": playhead,
            "selected_track_idx": selected,
            "ordered": ordered,
            "next_track_order": next,
        })
    };
    let abc = ["trk-a", "trk-b", "trk-c"];
    vec![
        clip("clip_items.vshp", 3.0, 0, &abc, 1),
        clip("clip_items.vshp", 0.0, 2, &abc, 7),
        clip("clip_items.vshp", 10.5, 5, &[], 0),
        json!({"op": "loop", "value": false}),
        clip("clip_items.vshp", 0.25, 1, &["trk-a", "trk-b"], 3),
        json!({"op": "loop", "value": true}),
        clip("clip_tracks.vshp", 7.0, 0, &["trk-a"], 4),
        clip("clip_tracks.vshp", 0.0, 3, &["a", "b", "c", "d", "e"], 2),
        clip("main.vshp", 2.0, 1, &["trk-a", "trk-b"], 0),
        clip("clip_none.vshp", 0.0, 0, &abc, 0),
        clip("minimal.vshp", 0.0, 0, &[], 0),
        clip("bad_magic.vshp", 0.0, 0, &[], 0),
    ]
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    let mut roots: Vec<String> = tl
        .params_by_root_track
        .iter()
        .map(|(k, p)| {
            let nan = p.pitch_edit.iter().filter(|v| v.is_nan()).count();
            format!(
                "{} frames={} nan={} extra={:?}",
                n(k),
                p.pitch_edit.len(),
                nan,
                p.extra_params
            )
        })
        .collect();
    roots.sort();
    json!({
        "tracks": tl.tracks.iter().map(|t| format!(
            "{} '{}' vol={} muted={} solo={} order={} algo={:?} compose={}",
            n(&t.id), t.name, t.volume, t.muted, t.solo, t.order, t.pitch_analysis_algo,
            t.compose_enabled,
        )).collect::<Vec<_>>(),
        "clips": tl.clips.iter().map(|c| format!(
            "{} '{}' track={} start={} length={} rate={} src={}..{} fades={}/{}",
            n(&c.id), c.name, n(&c.track_id), c.start_sec, c.length_sec, c.playback_rate(),
            c.source_start_sec(), c.source_end_sec(), c.fade_in_sec, c.fade_out_sec,
        )).collect::<Vec<_>>(),
        "roots": roots,
        "bpm": tl.bpm,
        "project_sec": tl.project_sec,
        "next_track_order": tl.next_track_order,
    })
}

fn run(tl: &mut TimelineState, _names: &Names, op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "clipboard" => {
            let path = fixtures_dir().join(op["file"].as_str().unwrap());
            let bytes = std::fs::read(&path).unwrap();
            let ordered: Vec<String> = op["ordered"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            match import_vsp_clipboard(
                &bytes,
                path.parent().unwrap(),
                op["playhead_sec"].as_f64().unwrap(),
                op["selected_track_idx"].as_u64().unwrap() as usize,
                &ordered,
                op["next_track_order"].as_i64().unwrap() as i32,
            ) {
                Ok(r) => {
                    *tl = r.timeline;
                    json!({"skipped_files": r.skipped_files, "beats_per_bar": r.beats_per_bar})
                }
                Err(error) => json!({ "error": error }),
            }
        }
        "loop" => {
            hifishifter_kernel::config::set_loop_new_clips_default(op["value"].as_bool().unwrap());
            Value::Null
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn vocalshifter_clipboard_trace_matches_fixture() {
    check_trace(
        "vocalshifter-clipboard.json",
        script(),
        seed(),
        run,
        summary,
    );
}
