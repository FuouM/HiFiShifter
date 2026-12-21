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

use hifishifter_kernel::project::{finalize_timeline_for_session, load_project_file};
use hifishifter_kernel::state::{
    BulkClipStatePatch, ClipStatePatch, LinkedParamCurvesPayload, MoveClipPayload, RippleMode,
    TimelineState,
};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn fixture_path() -> PathBuf {
    fixtures_dir().join("ts-port/clip-edits-trace.json")
}

fn seed() -> TimelineState {
    hifishifter_kernel::config::set_loop_new_clips_default(true);
    let path = fixtures_dir().join("projects/v4-midi-legacy.json");
    let bytes = std::fs::read(&path).unwrap();
    let pf = load_project_file(&bytes).unwrap();
    finalize_timeline_for_session(pf.timeline, &path, pf.version).0
}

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

// ── ids ─────────────────────────────────────────────────────────────────────────────────

#[derive(Default)]
struct Names {
    to_name: HashMap<String, String>,
    to_id: HashMap<String, String>,
    counts: HashMap<String, usize>,
}

impl Names {
    /// `prefix_<32 hex>` ids, and dashed UUIDs (clip groups).
    fn is_created(id: &str) -> Option<&str> {
        let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
        let dashed: Vec<&str> = id.split('-').collect();
        if dashed.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12]) && dashed.iter().all(|p| hex(p)) {
            return Some("group");
        }
        let (prefix, rest) = id.split_once('_')?;
        (rest.len() == 32 && hex(rest)).then_some(prefix)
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
            if let Some(group) = &clip.group_id {
                self.note(group);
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

/// Frames whose value differs from `pad`, as `first..last` runs.
fn runs(values: &[f32], pad: f32) -> String {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, v) in values.iter().enumerate() {
        let hit = *v != pad;
        match (start, hit) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                out.push(format!("{s}..{}", i - 1));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push(format!("{s}..{}", values.len() - 1));
    }
    out.join(",")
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

/// Test-only: writes values into a root's curve (growing it with the curve's pad), as a
/// drawing stroke would leave them. `pitch_edit` marks the curve user-modified.
fn draw(tl: &mut TimelineState, root: &str, key: &str, first: usize, values: &[f32]) {
    let entry = tl.params_by_root_track.entry(root.to_string()).or_default();
    let (curve, pad) = match key {
        "pitch_edit" => {
            entry.pitch_edit_user_modified = true;
            (&mut entry.pitch_edit, 0.0)
        }
        "tension_edit" => (&mut entry.tension_edit, 0.0),
        other => {
            let param = other.strip_prefix("extra:").unwrap();
            let pad = match param {
                "volume" | "breath_gain" => 1.0,
                "dyn" => -1.0,
                _ => 0.0,
            };
            (
                entry.extra_curves.entry(param.to_string()).or_default(),
                pad,
            )
        }
    };
    if curve.len() < first + values.len() {
        curve.resize(first + values.len(), pad);
    }
    curve[first..first + values.len()].copy_from_slice(values);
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
        let summary = summary(&tl, &names);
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
        "the clip-edit trace changed; if intended, regenerate with HFS_UPDATE_TS_PORT_FIXTURES=1 \
         and run the TS parity test"
    );
}
