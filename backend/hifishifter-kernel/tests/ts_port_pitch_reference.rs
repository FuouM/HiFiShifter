//! Pitch-reference conversion, replayed by the TypeScript port (stage D2c-4b):
//! `convert_clips_to_pitch_reference` (audio blocks to pitch-reference notes from an analysed
//! curve, in the source domain under rate, reverse and loop) and
//! `update_pitch_reference_from_track_params` (notes rewritten from the root's `pitch_edit`,
//! unedited frames falling back to the clip's own notes).
//!
//! The analysed curves come from the script (`compute_clip_pitch_midi` is stage F); the TS
//! test (`frontend/src/tsBackend/session/pitchReferenceCommands.parity.test.ts`) hands them to
//! the session through `SessionHost.clipPitchMidi`. Step 7 of the update (the roots'
//! original line re-assembled from the analysis cache) is stage F too: this test resets the
//! fields it writes to what `ensure_params_for_root` alone gives, as the TS session without
//! its `assembleRootPitch` hook leaves them.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_pitch_reference` from `backend/hifishifter-kernel`.

mod ts_port_support;

use hifishifter_kernel::state::{TimelineState, TrackParamsState};
use serde_json::{json, Value};
use std::collections::HashMap;
use ts_port_support::{check_trace, draw, seed, Names};

/// `[[count, value], ...]` expanded.
fn runs(v: &Value) -> Vec<f32> {
    v.as_array()
        .unwrap()
        .iter()
        .flat_map(|run| {
            let count = run[0].as_u64().unwrap() as usize;
            std::iter::repeat_n(run[1].as_f64().unwrap() as f32, count)
        })
        .collect()
}

fn ids(names: &Names, v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|c| names.id(c.as_str().unwrap()))
        .collect()
}

/// The fields `pitch_ledger::assemble` + `apply_assembled_pitch` write (stage F).
fn assembled_fields(entry: &mut TrackParamsState, from: &TrackParamsState) {
    entry.pitch_orig = from.pitch_orig.clone();
    entry.pitch_orig_key = from.pitch_orig_key.clone();
    entry.pitch_layout_key = from.pitch_layout_key.clone();
    entry.pitch_assembly_partial = from.pitch_assembly_partial;
    entry.has_pitch_adjustment_active = from.has_pitch_adjustment_active;
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "geom" => {
            let clip_id = names.id(op["clip"].as_str().unwrap());
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            for (key, v) in op["set"].as_object().unwrap() {
                match key.as_str() {
                    "playback_rate" => clip.set_playback_rate(v.as_f64().unwrap() as f32),
                    "reversed" => clip.set_reversed(v.as_bool().unwrap()),
                    "loop_enabled" => clip.set_loop_enabled(v.as_bool().unwrap()),
                    "source_start_sec" => clip.set_source_start_sec(v.as_f64().unwrap()),
                    "source_end_sec" => clip.set_source_end_sec(v.as_f64().unwrap()),
                    "length_sec" => clip.length_sec = v.as_f64().unwrap(),
                    "start_sec" => clip.start_sec = v.as_f64().unwrap(),
                    "loop_period_sec" => clip.loop_period_sec = v.as_f64(),
                    other => panic!("unknown field {other}"),
                }
            }
            clip.sync_take_from_flat();
            Value::Null
        }
        "draw" => {
            let root = names.id(op["root"].as_str().unwrap());
            tl.ensure_params_for_root(&root);
            draw(
                tl,
                &root,
                "pitch_edit",
                op["first"].as_u64().unwrap() as usize,
                &runs(&op["runs"]),
            );
            Value::Null
        }
        "convert" => {
            let clip_ids = ids(names, &op["clips"]);
            let candidates: Vec<String> = tl
                .pitch_reference_conversion_candidates(&clip_ids)
                .iter()
                .map(|c| c.id.clone())
                .collect();
            let curves: HashMap<String, Vec<f32>> = op["curves"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, r)| (names.id(name), runs(r)))
                .collect();
            let curves: HashMap<String, Vec<f32>> = curves
                .into_iter()
                .filter(|(id, _)| candidates.contains(id))
                .collect();
            tl.convert_clips_to_pitch_reference(&clip_ids, &curves);
            json!({ "candidates": candidates })
        }
        "update" => {
            let clip_ids = ids(names, &op["clips"]);
            let before = tl.clone();
            tl.update_pitch_reference_from_track_params(&clip_ids);
            // Undo step 7 (stage F): each entry keeps the assembled fields a plain
            // `ensure_params_for_root` of the pre-op timeline gives it.
            let roots: Vec<String> = tl.params_by_root_track.keys().cloned().collect();
            for root in roots {
                let mut fresh = before.clone();
                fresh.ensure_params_for_root(&root);
                let from = fresh.params_by_root_track[&root].clone();
                assembled_fields(tl.params_by_root_track.get_mut(&root).unwrap(), &from);
            }
            Value::Null
        }
        other => panic!("unknown op {other}"),
    }
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    json!({
        "clips": tl.clips.iter().map(|c| {
            let notes = c.pitch_source_notes().unwrap_or_default();
            format!(
                "{} on {} src={:?} color={} range={:?} takes={} active={:?} notes={} {}",
                n(&c.id), n(&c.track_id),
                c.source_path().as_deref().map(|p| p.rsplit('/').next().unwrap().to_string()),
                c.color, c.pitch_range().as_ref().map(|r| (r.min, r.max)), c.takes.len(),
                c.active_take_id.as_deref().map(n), notes.len(),
                notes.iter().take(6).map(|e| format!("[{}..{} {}]", e.start_sec, e.end_sec, e.note))
                    .collect::<Vec<_>>().join(""),
            )
        }).collect::<Vec<_>>(),
        "pitch_edit_frames": tl.params_by_root_track.iter()
            .map(|(root, e)| (n(root), json!(e.pitch_edit.len())))
            .collect::<serde_json::Map<_, _>>(),
    })
}

fn script() -> Vec<Value> {
    vec![
        // Nothing analysed: nothing converts.
        json!({"op": "convert", "clips": ["clip_audio", "clip_ref", "no_such"], "curves": {}}),
        // Reversed at rate 1.5; a curve run differing by less than 0.001 merges.
        json!({"op": "geom", "clip": "clip_audio", "set": {"playback_rate": 1.5,
               "reversed": true}}),
        json!({"op": "convert", "clips": ["clip_audio", "clip_ref", "clip_bend"], "curves": {
            "clip_audio": [[100, 60.0], [20, 60.0004], [80, 62.25], [150, 0.0], [250, 57.5]],
            "clip_ref": [[10, 70.0]]}}),
        // Loop: notes wrap into the media period.
        json!({"op": "convert", "clips": ["clip_loop", "clip_collapsed"], "curves": {
            "clip_loop": [[300, 64.0], [500, 65.0], [800, 66.5], [2, 67.0]],
            "clip_collapsed": []}}),
        // Forward at rate 0.5, part way into the media.
        json!({"op": "geom", "clip": "clip_collapsed", "set": {"playback_rate": 0.5,
               "source_start_sec": 0.75, "source_end_sec": 1.75}}),
        json!({"op": "convert", "clips": ["clip_collapsed", "clip_collapsed"], "curves": {
            "clip_collapsed": [[150, 50.0], [150, 52.0], [100, 53.0]]}}),
        // ── update_pitch_reference_from_track_params ──
        json!({"op": "update", "clips": ["clip_audio", "clip_loop", "clip_ref", "no_such"]}),
        json!({"op": "draw", "root": "track_bus", "first": 300, "runs": [[100, 61.5],
               [40, 0.0], [60, 72.0]]}),
        json!({"op": "update", "clips": ["clip_audio"]}),
        json!({"op": "draw", "root": "track_bus", "first": 0, "runs": [[30, 40.0]]}),
        json!({"op": "update", "clips": ["clip_loop", "clip_audio"]}),
        json!({"op": "draw", "root": "track_ref", "first": 50, "runs": [[200, 69.0],
               [100, 71.25]]}),
        json!({"op": "update", "clips": ["clip_ref", "clip_bend", "clip_follow"]}),
        json!({"op": "draw", "root": "track_orphan", "first": 1800, "runs": [[200, 55.0]]}),
        json!({"op": "update", "clips": ["clip_collapsed"]}),
        // A window running past the line leaves the clip alone.
        json!({"op": "geom", "clip": "clip_collapsed", "set": {"length_sec": 900.0}}),
        json!({"op": "update", "clips": ["clip_collapsed"]}),
        json!({"op": "geom", "clip": "clip_collapsed", "set": {"length_sec": 2.0,
               "reversed": true, "loop_enabled": true, "loop_period_sec": 0.4}}),
        json!({"op": "update", "clips": ["clip_collapsed"]}),
    ]
}

#[test]
fn pitch_reference_trace_matches_fixture() {
    check_trace("pitch-reference-trace.json", script(), seed(), run, summary);
}
