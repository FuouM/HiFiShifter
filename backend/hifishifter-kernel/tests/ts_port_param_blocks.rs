//! Parameter blocks, replayed by the TypeScript port (stage D2c-5): the app commands
//! `get_param_block_view`, `set_param_block_edits` and `restore_game_param_blocks`
//! (src-tauri `commands/param_blocks.rs`) over the kernel's `compose_param_block_view`,
//! `ParamBlockEditSet::replace`, `apply_curve_patches` and `restore_game_block_ranges`.
//!
//! The commands are copied here (the kernel crate can't reach the app): the payload is the
//! app's `view_payload`, built with `json!` as there; errors are `{"error": ..}`. The curve
//! revision is the app's `param_curve_revision`, which only a set with curve patches advances
//! in this script. Syllable analysis and GAME baselines come from the script (stage F
//! computes them). The view itself is a transport cache (`skip`), so it shows in the result,
//! not the state hash. The TS test is
//! `frontend/src/tsBackend/session/paramBlockCommands.parity.test.ts`.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_param_blocks` from `backend/hifishifter-kernel`.

mod ts_port_support;

use hifishifter_kernel::param_blocks::{
    apply_curve_patches, compose_param_block_view, editing::restore_game_block_ranges,
    validate_curve_patches, GameBlockBaseline, ParamBlockCurvePatch, ParamBlockEditSet,
    ParamBlockView, UserParamBlock,
};
use hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis;
use hifishifter_kernel::state::TimelineState;
use serde_json::{json, Value};
use std::cell::Cell;
use ts_port_support::{check_trace, seed, Names};

thread_local! {
    static CURVE_REVISION: Cell<u64> = const { Cell::new(0) };
}

fn curve_revision() -> u64 {
    CURVE_REVISION.with(Cell::get)
}

fn view_payload(view: &ParamBlockView, edits: &ParamBlockEditSet) -> Value {
    json!({
        "ok": true,
        "editRevision": view.edit_revision,
        "layoutKey": view.layout_key,
        "framePeriodMs": view.frame_period_ms,
        "blocks": view.blocks,
        "orphanCount": view.orphan_count,
        "analysisPending": view.analysis_pending,
        "curveRevision": curve_revision(),
        "edits": edits,
    })
}

fn current_edits(tl: &TimelineState, root: &str) -> ParamBlockEditSet {
    tl.params_by_root_track
        .get(root)
        .map(|params| params.param_block_edits.clone())
        .unwrap_or_default()
}

fn require_track(tl: &TimelineState, root: &str) -> Result<(), String> {
    if tl.tracks.iter().any(|track| track.id == root) {
        Ok(())
    } else {
        Err("unknown root parameter line".into())
    }
}

fn store(
    tl: &mut TimelineState,
    root: &str,
    edits: Option<ParamBlockEditSet>,
    view: &ParamBlockView,
) {
    tl.ensure_params_for_root(root);
    let params = tl.params_by_root_track.get_mut(root).unwrap();
    if let Some(edits) = edits {
        params.param_block_edits = edits;
    }
    params.param_block_view = Some(view.clone());
}

/// `param_blocks::get`.
fn get(tl: &mut TimelineState, root: &str) -> Result<Value, String> {
    require_track(tl, root)?;
    let edits = current_edits(tl, root);
    let view = compose_param_block_view(tl, root, &edits, tl.frame_period_ms())?;
    store(tl, root, None, &view);
    Ok(view_payload(&view, &edits))
}

/// `param_blocks::set` (the checkpoint is history only).
fn set(
    tl: &mut TimelineState,
    root: &str,
    expected_edit_revision: u64,
    edits: Vec<UserParamBlock>,
    patches: Vec<ParamBlockCurvePatch>,
    expected_curve_revision: Option<u64>,
    expected_geometry_signature: Option<String>,
) -> Result<Value, String> {
    validate_curve_patches(&patches)?;
    require_track(tl, root)?;
    if !patches.is_empty()
        && expected_geometry_signature
            .as_deref()
            .is_some_and(|signature| {
                signature
                    != hifishifter_kernel::pitch_analysis::build_root_pitch_layout_key(tl, root)
            })
    {
        return Err("Conflict: parameter geometry changed".into());
    }
    if !patches.is_empty() && expected_curve_revision != Some(curve_revision()) {
        return Err("Conflict: parameter curve changed".into());
    }
    let current = current_edits(tl, root);
    let next = current.replace(expected_edit_revision, edits)?;
    let frame_period_ms = tl.frame_period_ms();
    let view;
    if patches.is_empty() {
        view = compose_param_block_view(tl, root, &next, frame_period_ms)?;
        store(tl, root, Some(next.clone()), &view);
    } else {
        let mut candidate = apply_curve_patches(tl, root, &patches)?;
        view = compose_param_block_view(&candidate, root, &next, frame_period_ms)?;
        store(&mut candidate, root, Some(next.clone()), &view);
        *tl = candidate;
        CURVE_REVISION.with(|c| c.set(c.get() + 1));
    }
    Ok(view_payload(&view, &next))
}

/// `param_blocks::restore_game`.
fn restore(tl: &mut TimelineState, root: &str, ranges: &[(u32, u32)]) -> Result<Value, String> {
    require_track(tl, root)?;
    let current = current_edits(tl, root);
    let next = restore_game_block_ranges(tl, root, &current, ranges, tl.frame_period_ms())?;
    let view = compose_param_block_view(tl, root, &next, tl.frame_period_ms())?;
    store(tl, root, Some(next.clone()), &view);
    Ok(view_payload(&view, &next))
}

fn outcome(result: Result<Value, String>) -> Value {
    result.unwrap_or_else(|error| json!({ "error": error }))
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    let root = || names.id(op["root"].as_str().unwrap());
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
        "analysis" => {
            let clip_id = names.id(op["clip"].as_str().unwrap());
            let take_id = names.id(op["take"].as_str().unwrap());
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            let take = clip.takes.iter_mut().find(|t| t.id == take_id).unwrap();
            if let Some(v) = op.get("syllable") {
                take.syllable_analysis =
                    serde_json::from_value::<Option<TakeSyllableAnalysis>>(v.clone()).unwrap();
            }
            if let Some(v) = op.get("baseline") {
                take.game_block_baseline =
                    serde_json::from_value::<Option<GameBlockBaseline>>(v.clone()).unwrap();
            }
            Value::Null
        }
        "get" => outcome(get(tl, &root())),
        "set" => {
            let parsed = serde_json::from_value::<Vec<UserParamBlock>>(op["edits"].clone())
                .map_err(|e| e.to_string())
                .and_then(|edits| {
                    let patches = match op.get("curvePatches") {
                        Some(v) => serde_json::from_value::<Vec<ParamBlockCurvePatch>>(v.clone())
                            .map_err(|e| e.to_string())?,
                        None => Vec::new(),
                    };
                    set(
                        tl,
                        &root(),
                        op["expectedEditRevision"].as_u64().unwrap(),
                        edits,
                        patches,
                        op.get("expectedCurveRevision").and_then(Value::as_u64),
                        match op.get("expectedGeometrySignature") {
                            Some(Value::String(s)) if s == "<current>" => Some(
                                hifishifter_kernel::pitch_analysis::build_root_pitch_layout_key(
                                    tl,
                                    &root(),
                                ),
                            ),
                            Some(v) => v.as_str().map(str::to_owned),
                            None => None,
                        },
                    )
                });
            outcome(parsed)
        }
        "restore" => {
            let ranges: Vec<(u32, u32)> = op["ranges"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    let start = r["startFrame"].as_u64().unwrap();
                    let count = r["frameCount"].as_u64().unwrap();
                    (
                        start.min(u32::MAX as u64) as u32,
                        start.saturating_add(count).min(u32::MAX as u64) as u32,
                    )
                })
                .collect();
            outcome(restore(tl, &root(), &ranges))
        }
        other => panic!("unknown op {other}"),
    }
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let mut roots: Vec<(String, Value)> = tl
        .params_by_root_track
        .iter()
        .filter(|(_, params)| !params.param_block_edits.is_empty())
        .map(|(root, params)| {
            let edits = &params.param_block_edits;
            (
                names.name(root),
                json!(format!(
                    "rev={} blocks={} curves={}",
                    edits.revision,
                    edits.blocks.len(),
                    params.extra_curves.len()
                )),
            )
        })
        .collect();
    roots.sort_by(|a, b| a.0.cmp(&b.0));
    json!({ "edit_sets": roots.into_iter().collect::<serde_json::Map<_, _>>() })
}

fn span(clip: &str, take: &str, cycle: u32, start: f64, end: f64, label: &str) -> Value {
    json!({"clipId": clip, "takeId": take, "cycle": cycle, "sourceStartSec": start,
           "sourceEndSec": end, "label": label})
}

fn take_block(id: &str, seq: u64, members: Vec<Value>) -> Value {
    json!({"id": id, "geometry": {"kind": "take", "members": members}, "createdSeq": seq})
}

fn script() -> Vec<Value> {
    let a = |s: f64, e: f64| span("clip_audio", "take_a", 0, s, e, "syllable");
    let syllables = json!({"algorithm": "game", "algorithmVersion": 3, "sourceDigest": "d",
        "sourceSpansSec": [
            {"startSec": 1.6, "endSec": 2.0, "midiNote": 60.5},
            {"startSec": 2.0, "endSec": 2.4, "midiNote": null},
            {"startSec": 2.3, "endSec": 2.9, "midiNote": 62.0, "eventId": "ev-3"},
            {"startSec": 3.0, "endSec": 3.5, "midiNote": 64.25},
            {"startSec": 4.0, "endSec": 4.2, "midiNote": null},
            {"startSec": 5.9, "endSec": 6.6, "midiNote": 65.0},
            {"startSec": 7.0, "endSec": 7.0, "midiNote": 66.0}],
        "analyzedWindowSec": [0.0, 7.0]});
    let baseline = |spans: Value| {
        json!({"revision": 4, "algorithm": "game",
        "algorithmVersion": 1, "sourceSpansSec": spans, "analyzedWindowSec": [0.0, 8.0]})
    };
    let loop_spans = json!([
        {"startSec": 0.1, "endSec": 0.5, "midiNote": 57.0},
        {"startSec": 0.6, "endSec": 1.1, "midiNote": 59.0},
        {"startSec": 1.5, "endSec": 2.0, "midiNote": null},
        {"startSec": 1.9, "endSec": 2.3, "midiNote": 61.0}]);
    let audio_baseline = json!([
        {"startSec": 1.7, "endSec": 2.2, "midiNote": 60.0},
        {"startSec": 2.5, "endSec": 3.1, "midiNote": 63.0},
        {"startSec": 4.4, "endSec": 5.0, "midiNote": null}]);
    vec![
        // MIDI-note base blocks (take-less legacy notes, MIDI takes).
        json!({"op": "get", "root": "track_ref"}),
        json!({"op": "get", "root": "track_bus"}),
        json!({"op": "get", "root": "no_such"}),
        // Syllable analysis on a reversed take at rate 1.1 x 1.5; a GAME baseline on the
        // looped take (period 1e-9 falls back to the media duration, the anchor past it).
        json!({"op": "analysis", "clip": "clip_audio", "take": "take_a", "syllable": syllables,
               "baseline": baseline(audio_baseline)}),
        json!({"op": "analysis", "clip": "clip_loop", "take": "take_loop",
               "baseline": baseline(loop_spans)}),
        json!({"op": "get", "root": "track_bus"}),
        // User blocks: a full base cover, a manual root block, a tombstone, a group with a
        // transition, and a take block on a missing clip (orphan).
        json!({"op": "set", "root": "track_bus", "expectedEditRevision": 0, "edits": [
            {"id": "u_full", "geometry": {"kind": "take", "members": [a(2.0, 2.4)]},
             "value": 3.5, "createdSeq": 1, "transitionOutSec": 0.05,
             "baseCover": {"spans": [a(2.0, 2.4)], "full": true}},
            {"id": "u_root", "geometry": {"kind": "root", "span": {"startSec": 10.0,
             "endSec": 10.75}}, "manual": true, "value": -2.0, "createdSeq": 2},
            {"id": "u_dead", "geometry": {"kind": "take", "members": [a(3.0, 3.5)]},
             "deleted": true, "createdSeq": 3},
            {"id": "u_group", "geometry": {"kind": "group", "children": [
                take_block("g1", 4, vec![a(1.6, 1.8)]),
                {"id": "g2", "geometry": {"kind": "take", "members": [a(4.0, 4.2)]},
                 "createdSeq": 5, "transitionOutSec": 0.02, "value": 1.0}]},
             "createdSeq": 4},
            take_block("u_orphan", 6, vec![span("gone", "take_x", 0, 0.0, 1.0, "manual")]),
            take_block("u_loop", 7, vec![span("clip_loop", "take_loop", 2, 0.2, 0.45,
                "gameBaseline")]),
        ]}),
        // Stale revision; overlapping members; deleted root.
        json!({"op": "set", "root": "track_bus", "expectedEditRevision": 0, "edits": []}),
        json!({"op": "set", "root": "track_bus", "expectedEditRevision": 1, "edits": [
            take_block("bad", 1, vec![a(2.0, 2.4), a(2.2, 2.6)])]}),
        json!({"op": "set", "root": "track_bus", "expectedEditRevision": 1, "edits": [
            {"id": "r", "geometry": {"kind": "root", "span": {"startSec": 1.0, "endSec": 2.0}},
             "deleted": true}]}),
        // Curve patches: geometry and curve CAS, then a committed patch.
        json!({"op": "set", "root": "track_bus", "expectedEditRevision": 1, "edits": [],
               "curvePatches": [{"param": "breath_gain", "startFrame": 10, "values": [0.5]}],
               "expectedCurveRevision": 0, "expectedGeometrySignature": "stale"}),
        json!({"op": "set", "root": "track_bus", "expectedEditRevision": 1, "edits": [],
               "curvePatches": [{"param": "breath_gain", "startFrame": 10, "values": [0.5]}],
               "expectedCurveRevision": 7}),
        json!({"op": "set", "root": "track_bus", "expectedEditRevision": 1, "edits": [
            take_block("p1", 9, vec![a(3.0, 3.25)])],
               "curvePatches": [{"param": "breath_gain", "startFrame": 200,
                 "values": [0.25, 0.5, 0.75]}, {"param": "pitch", "startFrame": 0,
                 "values": [61.0, 61.5]}],
               "expectedCurveRevision": 0, "expectedGeometrySignature": "<current>"}),
        json!({"op": "set", "root": "track_bus", "expectedEditRevision": 2, "edits": [],
               "curvePatches": [{"param": "x", "startFrame": 999999, "values": [1.0, 2.0]}],
               "expectedCurveRevision": 1}),
        // v1 wire: `groupedFrom` with two children becomes a group.
        json!({"op": "set", "root": "track_ref", "expectedEditRevision": 0, "edits": [
            {"id": "v1", "geometry": {"kind": "take", "members": [
                span("clip_bend", "take_bend", 0, 0.0, 0.5, "midiNote")]},
             "groupedFrom": [take_block("c1", 1, vec![span("clip_bend", "take_bend", 0,
                0.0, 0.25, "midiNote")]), take_block("c2", 2, vec![span("clip_bend",
                "take_bend", 0, 0.5, 0.75, "midiNote")])], "createdSeq": 1}]}),
        // GAME restore over ranges (root pieces split, take members cut, group degrades).
        json!({"op": "set", "root": "track_bus", "expectedEditRevision": 2, "edits": [
            {"id": "w_root", "geometry": {"kind": "root", "span": {"startSec": 0.5,
             "endSec": 2.5}}, "manual": true, "createdSeq": 1},
            {"id": "w_group", "geometry": {"kind": "group", "children": [
                {"id": "w_r1", "geometry": {"kind": "root", "span": {"startSec": 6.0,
                 "endSec": 6.5}}, "createdSeq": 2},
                {"id": "w_r2", "geometry": {"kind": "root", "span": {"startSec": 7.5,
                 "endSec": 8.0}}, "createdSeq": 3}]}, "value": 2.5, "createdSeq": 2},
            take_block("w_take", 4, vec![a(1.6, 2.9)])]}),
        json!({"op": "restore", "root": "track_bus", "ranges": [
            {"startFrame": 300, "frameCount": 100}, {"startFrame": 1250, "frameCount": 150},
            {"startFrame": 40, "frameCount": 0}]}),
        json!({"op": "restore", "root": "track_bus", "ranges": [
            {"startFrame": 0, "frameCount": 1700}]}),
        json!({"op": "restore", "root": "no_such", "ranges": []}),
        // Geometry changes recompose the same edits: forward, then a section loop.
        json!({"op": "geom", "clip": "clip_audio", "set": {"reversed": false,
               "playback_rate": 0.75}}),
        json!({"op": "get", "root": "track_bus"}),
        json!({"op": "geom", "clip": "clip_loop", "set": {"loop_period_sec": 0.5,
               "source_start_sec": 0.25, "source_end_sec": 0.75, "length_sec": 2.2}}),
        json!({"op": "get", "root": "track_bus"}),
        json!({"op": "geom", "clip": "clip_loop", "set": {"reversed": true}}),
        json!({"op": "restore", "root": "track_bus", "ranges": [
            {"startFrame": 100, "frameCount": 250}]}),
        // A shortened clip cuts its base blocks; a pending analysis window.
        json!({"op": "geom", "clip": "clip_audio", "set": {"length_sec": 0.9,
               "start_sec": 0.333}}),
        json!({"op": "analysis", "clip": "clip_audio", "take": "take_a", "syllable": {
            "algorithm": "game", "algorithmVersion": 3, "sourceDigest": "d",
            "sourceSpansSec": [{"startSec": 2.05, "endSec": 2.95, "midiNote": 61.0}],
            "analyzedWindowSec": [2.5, 3.0]}}),
        json!({"op": "get", "root": "track_bus"}),
        json!({"op": "set", "root": "track_bus", "expectedEditRevision": 7, "edits": []}),
    ]
}

#[test]
fn param_blocks_trace_matches_fixture() {
    check_trace("param-blocks-trace.json", script(), seed(), run, summary);
}
