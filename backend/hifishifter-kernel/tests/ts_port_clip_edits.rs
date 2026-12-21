//! Clip moves, ripple, gap closing, linked parameter curves and clip groups, replayed by the
//! TypeScript port (stage D2a).
//!
//! The `v4-midi-legacy` project fixture is opened the way `open_project` does it, a few
//! parameter edits are drawn on its root tracks, and a fixed script of clip edits runs on it
//! through the kernel's `TimelineState` methods. The ripple steps run the glue of the app's
//! `move_clips` / `remove_clips` commands (src-tauri `commands/timeline.rs`), copied below.
//! After every step the test records what the op returned, a short summary (null when it
//! equals the previous step's) and the blake3 hash of the whole state, as
//! `ts_port_edit_ops.rs` does. Created ids are renamed `clip#N` / `group#N` in order of first
//! appearance.
//!
//! The TS test (`frontend/src/tsBackend/kernel/clipMoves.parity.test.ts`) replays the script
//! from the same file and must produce the same results and hashes.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_clip_edits`.

mod ts_port_support;

use hifishifter_kernel::state::{
    BulkClipStatePatch, ClipStatePatch, LinkedParamCurvesPayload, MoveClipPayload, RippleMode,
    TimelineState,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use ts_port_support::{check_trace, draw, runs, seed, Names};

fn ramp(from: f64, step: f64, count: usize) -> Vec<f64> {
    (0..count).map(|i| from + step * i as f64).collect()
}

fn script() -> Vec<Value> {
    vec![
        // ── edits to carry: track_bus is the root of track_vox / track_vox2 ──
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 1190,
               "values": ramp(60.0, 0.25, 70)}),
        json!({"op": "draw", "root": "track_bus", "key": "tension_edit", "first": 1300,
               "values": [0.5, 0.5, 0.0, -0.25, 0.75]}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:volume", "first": 1210,
               "values": [1.5, 1.5, 1.0, 1.25]}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:breath_gain", "first": 1220,
               "values": [0.4, 0.6]}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:dyn", "first": 1205,
               "values": [0.3, -1.0, 0.0]}),
        json!({"op": "draw", "root": "track_ref", "key": "extra:hifigan_tension", "first": 100,
               "values": ramp(20.0, -1.5, 30)}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:pan", "first": 210,
               "values": [0.25, -0.5]}),
        // ── linked params ──
        json!({"op": "get_linked", "clip": "clip_follow"}),
        json!({"op": "get_linked", "clip": "missing"}),
        json!({"op": "get_linked", "clip": "clip_collapsed"}),
        json!({"op": "apply_linked", "clip": "clip_loop", "linked": {
            "pitchEdit": [61.0, 0.0, 62.5], "extraCurves": {"pan": [0.5, 0.5], "growl": [3.0]}}}),
        json!({"op": "apply_linked", "clip": "clip_ref", "linked": {"tensionEdit": [0.1, 0.2]}}),
        json!({"op": "apply_linked", "clip": "missing", "linked": {}}),
        // ── moves ──
        json!({"op": "move", "linked": true, "moves": [
            {"clipId": "clip_follow", "startSec": 9.0}]}),
        json!({"op": "move", "linked": true, "moves": [
            {"clipId": "clip_follow", "startSec": 2.0, "trackId": "track_ref"}]}),
        json!({"op": "move_ripple", "mode": "off", "link": true, "linked": false, "moves": [
            {"clipId": "clip_audio", "startSec": 20.0,
             "autoFadeInSec": 0.25, "autoFadeOutSec": -1.0}]}),
        json!({"op": "move", "linked": true, "moves": [
            {"clipId": "clip_ref", "startSec": 30.0, "trackId": "missing"},
            {"clipId": "clip_ref", "startSec": 31.0},
            {"clipId": "missing", "startSec": 1.0},
            {"clipId": "clip_bend", "startSec": -3.0, "trackId": "track_vox"}]}),
        json!({"op": "move", "linked": true, "moves": [
            {"clipId": "clip_loop", "startSec": 100.0}]}),
        // ── ripple (the app commands' glue) ──
        json!({"op": "move_ripple", "mode": "track", "link": true, "linked": true, "moves": [
            {"clipId": "clip_bend", "startSec": 0.5}]}),
        json!({"op": "move_ripple", "mode": "all", "link": false, "linked": false, "moves": [
            {"clipId": "clip_follow", "startSec": 3.5}]}),
        json!({"op": "remove_ripple", "mode": "track", "link": true, "clips": ["clip_bend"]}),
        json!({"op": "remove_ripple", "mode": "all", "link": true, "clips": ["missing"]}),
        json!({"op": "remove_ripple", "mode": "off", "link": true, "clips": ["clip_collapsed"]}),
        // ── close gaps ──
        json!({"op": "close_gaps", "track": "track_vox", "from": 0.5, "link": true}),
        json!({"op": "close_gaps", "track": "track_vox", "from": 0.5, "link": true}),
        json!({"op": "close_gaps", "track": "track_ref", "from": -1.0, "link": false}),
        // ── groups ──
        json!({"op": "group", "clips": ["clip_ref", "clip_loop", "missing"]}),
        json!({"op": "group", "clips": ["clip_ref"]}),
        json!({"op": "toggle_group", "group": "group#1"}),
        json!({"op": "group", "clips": ["clip_follow", "clip_audio"]}),
        json!({"op": "ungroup", "clips": ["clip_ref"]}),
        json!({"op": "toggle_group", "group": "group#2"}),
        json!({"op": "ungroup", "clips": ["clip_audio", "clip_follow"]}),
        // ── off-grid starts: extraction reads the clip's own frames, clearing the cover ──
        json!({"op": "draw", "root": "track_ref", "key": "tension_edit", "first": 1595,
               "values": [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0]}),
        json!({"op": "move", "linked": true, "moves": [
            {"clipId": "clip_follow", "startSec": 7.0013}]}),
        json!({"op": "get_linked", "clip": "clip_follow"}),
        json!({"op": "move", "linked": true, "moves": [
            {"clipId": "clip_follow", "startSec": 12.0}]}),
    ]
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    let mut roots: Vec<&String> = tl.params_by_root_track.keys().collect();
    roots.sort();
    json!({
        "clips": tl.clips.iter().map(|c| format!(
            "{} track={} start={} length={} group={} auto_fade=[{}, {}]",
            n(&c.id), n(&c.track_id), c.start_sec, c.length_sec,
            c.group_id.as_deref().map(n).unwrap_or_else(|| "-".into()),
            c.auto_fade_in_sec, c.auto_fade_out_sec,
        )).collect::<Vec<_>>(),
        "params": roots.iter().map(|root| {
            let p = &tl.params_by_root_track[*root];
            let mut extra: Vec<String> = p.extra_curves.iter()
                .map(|(k, v)| format!("{k}[{}]:{}", v.len(), runs(v, 0.0)))
                .collect();
            extra.sort();
            format!(
                "{} pitch[{}]{}:{} tension[{}]:{} {}",
                n(root), p.pitch_edit.len(), if p.pitch_edit_user_modified { "*" } else { "" },
                runs(&p.pitch_edit, 0.0), p.tension_edit.len(), runs(&p.tension_edit, 0.0),
                extra.join(" "),
            )
        }).collect::<Vec<_>>(),
        "compose": tl.tracks.iter().filter(|t| t.compose_enabled).map(|t| n(&t.id)).collect::<Vec<_>>(),
        "project_sec": tl.project_sec,
        "disabled_groups": tl.disabled_group_ids.iter().map(|g| n(g)).collect::<Vec<_>>(),
    })
}

// ── the app commands' ripple glue (src-tauri `commands/timeline.rs`) ─────────────────────

fn ripple_mode(mode: &str) -> RippleMode {
    RippleMode::from_persisted(mode)
}

fn move_with_ripple(
    tl: &mut TimelineState,
    moves: &[MoveClipPayload],
    move_linked_params: bool,
    mode: RippleMode,
    link: bool,
) -> Vec<String> {
    let mut affected: HashSet<String> = HashSet::new();
    let before: HashMap<String, (String, f64, f64)> = moves
        .iter()
        .filter_map(|m| {
            tl.clips.iter().find(|c| c.id == m.clip_id).map(|c| {
                (
                    c.id.clone(),
                    (c.track_id.clone(), c.start_sec, c.length_sec),
                )
            })
        })
        .collect();
    for (track_id, _, _) in before.values() {
        if let Some(root) = tl.resolve_root_track_id(track_id) {
            affected.insert(root);
        }
    }
    tl.move_clips(moves, move_linked_params);
    let auto_fade_updates: Vec<BulkClipStatePatch> = moves
        .iter()
        .filter(|m| m.auto_fade_in_sec.is_some() || m.auto_fade_out_sec.is_some())
        .map(|m| BulkClipStatePatch {
            clip_id: m.clip_id.clone(),
            patch: ClipStatePatch {
                auto_fade_in_sec: m.auto_fade_in_sec,
                auto_fade_out_sec: m.auto_fade_out_sec,
                ..Default::default()
            },
        })
        .collect();
    if !auto_fade_updates.is_empty() {
        tl.patch_clips_state(
            &auto_fade_updates,
            hifishifter_kernel::config::clip_policy(),
        );
    }
    if mode != RippleMode::Off && !before.is_empty() {
        let origin = before
            .values()
            .map(|(_, s, _)| *s)
            .fold(f64::INFINITY, f64::min);
        let old_right_edge = before
            .values()
            .map(|(_, s, l)| *s + *l)
            .fold(f64::NEG_INFINITY, f64::max);
        let new_right_edge = moves
            .iter()
            .filter_map(|m| {
                tl.clips
                    .iter()
                    .find(|c| c.id == m.clip_id)
                    .map(|c| c.start_sec + c.length_sec)
            })
            .fold(f64::NEG_INFINITY, f64::max);
        let tracks = (mode == RippleMode::Track).then(|| {
            before
                .values()
                .map(|(t, _, _)| t.clone())
                .collect::<HashSet<String>>()
        });
        let edited: Vec<&str> = before.keys().map(|s| s.as_str()).collect();
        let shifted = tl.ripple_shift_clips(
            &edited,
            tracks.as_ref(),
            origin,
            new_right_edge - old_right_edge,
            link,
        );
        for clip_id in shifted {
            if let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) {
                if let Some(root) = tl.resolve_root_track_id(&clip.track_id) {
                    affected.insert(root);
                }
            }
        }
    }
    for m in moves {
        if let Some(clip) = tl.clips.iter().find(|c| c.id == m.clip_id) {
            if let Some(root) = tl.resolve_root_track_id(&clip.track_id) {
                affected.insert(root);
            }
        }
    }
    let mut out: Vec<String> = affected.into_iter().collect();
    out.sort();
    out
}

fn remove_with_ripple(
    tl: &mut TimelineState,
    clip_ids: &[String],
    mode: RippleMode,
    link: bool,
) -> Vec<String> {
    let mut affected: HashSet<String> = HashSet::new();
    let mut origin = f64::INFINITY;
    let mut old_right_edge = f64::NEG_INFINITY;
    let mut removed_tracks: HashSet<String> = HashSet::new();
    let mut found_any = false;
    for clip_id in clip_ids {
        if let Some(clip) = tl.clips.iter().find(|c| c.id == *clip_id) {
            found_any = true;
            origin = origin.min(clip.start_sec);
            old_right_edge = old_right_edge.max(clip.start_sec + clip.length_sec);
            removed_tracks.insert(clip.track_id.clone());
            if let Some(root) = tl.resolve_root_track_id(&clip.track_id) {
                affected.insert(root);
            }
        }
    }
    let edited: Vec<&str> = clip_ids.iter().map(|s| s.as_str()).collect();
    tl.remove_clips(clip_ids);
    if mode != RippleMode::Off && found_any {
        let tracks = (mode == RippleMode::Track).then_some(removed_tracks);
        let shifted = tl.ripple_shift_clips(
            &edited,
            tracks.as_ref(),
            origin,
            origin - old_right_edge,
            link,
        );
        for clip_id in shifted {
            if let Some(clip) = tl.clips.iter().find(|c| c.id == clip_id) {
                if let Some(root) = tl.resolve_root_track_id(&clip.track_id) {
                    affected.insert(root);
                }
            }
        }
    }
    let mut out: Vec<String> = affected.into_iter().collect();
    out.sort();
    out
}

// ── the ops ─────────────────────────────────────────────────────────────────────────────

fn ids(names: &Names, v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| names.id(x.as_str().unwrap()))
        .collect()
}

fn moves(names: &Names, v: &Value) -> Vec<MoveClipPayload> {
    let mut out: Vec<MoveClipPayload> = serde_json::from_value(v.clone()).unwrap();
    for m in &mut out {
        m.clip_id = names.id(&m.clip_id);
        m.track_id = m.track_id.as_deref().map(|t| names.id(t));
    }
    out
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    let id = |key: &str| names.id(op[key].as_str().unwrap());
    match op["op"].as_str().unwrap() {
        "draw" => {
            let values: Vec<f32> = op["values"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect();
            draw(
                tl,
                &id("root"),
                op["key"].as_str().unwrap(),
                op["first"].as_u64().unwrap() as usize,
                &values,
            );
            Value::Null
        }
        "get_linked" => json!(tl.extract_clip_linked_params(&id("clip"))),
        "apply_linked" => {
            let linked: LinkedParamCurvesPayload =
                serde_json::from_value(op["linked"].clone()).unwrap();
            json!(tl.apply_linked_params_to_clip(&id("clip"), &linked))
        }
        "move" => {
            let moves = moves(names, &op["moves"]);
            tl.move_clips(&moves, op["linked"].as_bool().unwrap());
            Value::Null
        }
        "move_ripple" => {
            let moves = moves(names, &op["moves"]);
            json!(move_with_ripple(
                tl,
                &moves,
                op["linked"].as_bool().unwrap(),
                ripple_mode(op["mode"].as_str().unwrap()),
                op["link"].as_bool().unwrap(),
            ))
        }
        "remove_ripple" => json!(remove_with_ripple(
            tl,
            &ids(names, &op["clips"]),
            ripple_mode(op["mode"].as_str().unwrap()),
            op["link"].as_bool().unwrap(),
        )),
        // `close_track_gaps` (src-tauri): the plan, then `move_clips` when it is not empty.
        "close_gaps" => {
            let moves = tl.close_track_gaps_moves(&id("track"), op["from"].as_f64().unwrap());
            if !moves.is_empty() {
                tl.move_clips(&moves, op["link"].as_bool().unwrap());
            }
            json!(moves.len())
        }
        "group" => {
            tl.group_clips(&ids(names, &op["clips"]));
            Value::Null
        }
        "ungroup" => {
            tl.ungroup_clips(&ids(names, &op["clips"]));
            Value::Null
        }
        "toggle_group" => json!(tl.toggle_group_disabled(&id("group"))),
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn clip_edit_script_trace_matches_the_fixture() {
    check_trace("clip-edits-trace.json", script(), seed(), run, summary);
}
