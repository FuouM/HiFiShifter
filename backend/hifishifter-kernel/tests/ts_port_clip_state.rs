//! Clip state patches, splits (plain and with the split transition) and bulk duplication,
//! replayed by the TypeScript port (stage D2b).
//!
//! As in `ts_port_clip_edits.rs`, the `v4-midi-legacy` project is opened, a fixed script runs
//! on it through the kernel's `TimelineState` methods, and every step records its result, a
//! short summary and the blake3 hash of the whole state. `split_transition_options` below
//! copies the app's mapping from the UI settings (src-tauri `commands/timeline.rs`).
//!
//! The TS test (`frontend/src/tsBackend/kernel/clipState.parity.test.ts`) replays the script
//! from the same file and must produce the same results and hashes.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_clip_state`.

mod ts_port_support;

use hifishifter_kernel::state::{
    BulkClipStatePatch, ClipPolicy, ClipStatePatch, DuplicateClipsBulkPayload,
    DuplicateClipsTrackMode, SplitTransitionDurationUnit, SplitTransitionMode,
    SplitTransitionOptions, TimelineState,
};
use serde_json::{json, Value};
use ts_port_support::{check_trace, draw, runs, seed, Names};

fn ramp(from: f64, step: f64, count: usize) -> Vec<f64> {
    (0..count).map(|i| from + step * i as f64).collect()
}

fn overlap(extra: Value) -> Value {
    let mut base = json!({
        "enabled": true, "mode": "overlap", "durationUnit": "seconds", "durationSec": 0.01,
        "durationPercent": 1.0, "curve": "keep", "overlapCrossfade": "auto",
        "autoCrossfade": true,
    });
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    base
}

fn script() -> Vec<Value> {
    let sync = json!({"loopNewClips": true, "syncEditsAcrossTakes": true});
    let nosync = json!({"loopNewClips": true, "syncEditsAcrossTakes": false});
    vec![
        // ── patches ──
        json!({"op": "patch", "clip": "clip_audio", "policy": sync,
               "patch": {"startSec": 2.0, "lengthSec": 2.5, "name": "vox moved"}}),
        json!({"op": "patch", "clip": "clip_audio", "policy": sync,
               "patch": {"sourceStartSec": 2.5, "sourceEndSec": 6.0}}),
        json!({"op": "patch", "clip": "clip_audio", "policy": sync, "patch": {"reversed": false}}),
        json!({"op": "patch", "clip": "clip_audio", "policy": nosync,
               "patch": {"playbackRate": 1.25, "sourceStartSec": 3.0}}),
        json!({"op": "patch", "clip": "clip_audio", "policy": sync,
               "patch": {"clipPlaybackRate": 0.75, "takeGain": 0.8, "itemGain": 1.5,
                         "muted": true}}),
        json!({"op": "patch", "clip": "clip_audio", "policy": sync, "patch": {"channelMode": 2}}),
        json!({"op": "patch", "clip": "clip_audio", "policy": sync,
               "patch": {"reversed": true, "playbackRate": 0.5}}),
        json!({"op": "patch", "clip": "clip_loop", "policy": sync,
               "patch": {"loopEnabled": false, "fadeInSec": 0.5, "fadeOutSec": 20.0,
                         "fadeInShape": 1.0, "fadeOutDir": 0.5, "color": "#ff0000",
                         "fadeInS": 0.25}}),
        json!({"op": "patch", "clip": "clip_loop", "policy": sync, "patch": {"lengthSec": -1.0}}),
        json!({"op": "patch", "clip": "clip_loop", "policy": sync,
               "patch": {"loopEnabled": true, "lengthSec": 7.5}}),
        json!({"op": "patch", "clip": "clip_collapsed", "policy": sync,
               "patch": {"sourceStartSec": 1.0, "sourceEndSec": 0.5, "snapOffsetSec": 0.3,
                         "autoFadeInSec": 0.2, "autoFadeOutSec": 0.1}}),
        json!({"op": "patch", "clip": "clip_collapsed", "policy": nosync,
               "patch": {"playbackRate": 0.05, "clipPlaybackRate": 20.0, "fadeInDir": -4.0}}),
        json!({"op": "patch", "clip": "missing", "policy": sync, "patch": {"name": "x"}}),
        json!({"op": "patch", "clip": "clip_ref", "policy": sync,
               "patch": {"lengthSec": 6.0, "startSec": -2.0, "sourceStartSec": 0.5}}),
        json!({"op": "patch", "clip": "clip_bend", "policy": sync,
               "patch": {"formantMorph": {"enabled": true, "targetF1Hz": 700.0, "strength": 0.5}, "hostGroupId": 3}}),
        json!({"op": "patches", "policy": sync, "updates": [
            {"clipId": "clip_follow", "muted": true, "fadeInSec": 0.1},
            {"clipId": "clip_bend", "gain": 0.5, "startSec": 4.5},
            {"clipId": "missing", "muted": true}]}),
        // ── splits ──
        json!({"op": "can_split", "clip": "clip_audio", "sec": 2.0}),
        json!({"op": "can_split", "clip": "clip_audio", "sec": 3.1}),
        json!({"op": "can_split", "clip": "missing", "sec": 3.1}),
        json!({"op": "split", "clip": "clip_audio", "sec": 3.0, "transition": null}),
        json!({"op": "split", "clip": "clip_loop", "sec": 3.3,
               "transition": overlap(json!({"mode": "fade", "durationSec": 0.05}))}),
        json!({"op": "split", "clip": "clip_ref", "sec": 1.5, "transition": overlap(json!({}))}),
        json!({"op": "split", "clip": "clip_collapsed", "sec": 10.0,
               "transition": overlap(json!({"durationUnit": "percent", "durationPercent": 5.0,
                                             "curve": "3", "overlapCrossfade": "always",
                                             "autoCrossfade": false}))}),
        json!({"op": "split", "clip": "clip_bend", "sec": 5.0,
               "transition": overlap(json!({"enabled": false}))}),
        json!({"op": "split", "clip": "clip_bend", "sec": 5.0, "transition": null}),
        json!({"op": "split", "clip": "clip#2", "sec": 3.5,
               "transition": overlap(json!({"mode": "fade", "durationUnit": "percent",
                                             "durationPercent": 40.0, "curve": "1"}))}),
        // ── multi-clip split with groups ──
        json!({"op": "set_group", "clips": ["clip_loop", "clip_follow", "clip#1"],
               "group": "g_a"}),
        json!({"op": "set_group", "clips": ["clip_audio"], "group": "g_b"}),
        json!({"op": "split_many", "clips": ["clip_loop", "clip_follow", "missing", "clip_audio"],
               "sec": 6.5, "transition": overlap(json!({}))}),
        json!({"op": "split_many", "clips": ["clip#2", "clip_audio"], "sec": 3.25,
               "transition": null}),
        json!({"op": "split_many", "clips": ["clip_loop"], "sec": 100.0, "transition": null}),
        // ── duplicates ──
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 1180,
               "values": ramp(55.0, 0.5, 60)}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:volume", "first": 1250,
               "values": [1.5, 0.5]}),
        json!({"op": "dup", "payload": {
            "sourceClipIds": ["clip_follow", "clip_follow", "clip_audio", "missing"],
            "deltaSec": 10.0, "trackMode": {"kind": "same_track"},
            "copyLinkedParams": true, "selectCreatedClips": true}}),
        json!({"op": "dup", "payload": {
            "sourceClipIds": ["clip_audio", "clip_ref"], "deltaSec": 0.5,
            "trackMode": {"kind": "offset_tracks", "offset": 2}, "renameCopies": false}}),
        json!({"op": "dup", "payload": {
            "sourceClipIds": ["clip_bend"], "deltaSec": -100.0,
            "trackMode": {"kind": "offset_tracks", "offset": -5}}}),
        json!({"op": "dup", "payload": {
            "sourceClipIds": ["clip_follow", "clip_loop"], "deltaSec": 1.0,
            "trackMode": {"kind": "explicit_mapping",
                          "mapping": {"track_vox": "track_ref", "track_x": "track_vox"}},
            "copyLinkedParams": true}}),
        json!({"op": "dup", "payload": {
            "sourceClipIds": ["clip_loop", "clip_ref", "clip_follow"], "deltaSec": 0.0,
            "trackMode": {"kind": "new_tracks"}, "selectCreatedClips": true}}),
        json!({"op": "select_track", "track": "track_vox2"}),
        json!({"op": "dup", "payload": {
            "sourceClipIds": ["clip_ref", "clip_follow", "clip_loop"], "deltaSec": 2.0,
            "trackMode": {"kind": "same_track"}, "placeOnSelectedTrack": true,
            "copyLinkedParams": true}}),
        json!({"op": "dup", "payload": {
            "sourceClipIds": ["missing"], "deltaSec": 1.0, "trackMode": {"kind": "same_track"},
            "selectCreatedClips": true}}),
    ]
}

/// `split_transition_options` (src-tauri `commands/timeline.rs`), from the UI settings.
fn split_transition_options(s: &Value) -> SplitTransitionOptions {
    let curve = s["curve"].as_str().unwrap();
    SplitTransitionOptions {
        enabled: s["enabled"].as_bool().unwrap(),
        mode: if s["mode"] == "overlap" {
            SplitTransitionMode::ExtendOverlap
        } else {
            SplitTransitionMode::FadeOnly
        },
        duration_unit: if s["durationUnit"] == "percent" {
            SplitTransitionDurationUnit::Percent
        } else {
            SplitTransitionDurationUnit::Seconds
        },
        duration_sec: s["durationSec"].as_f64().unwrap(),
        duration_percent: s["durationPercent"].as_f64().unwrap(),
        curve: (curve != "keep").then(|| curve.to_string()),
        overlap_fades: s["autoCrossfade"].as_bool().unwrap() || s["overlapCrossfade"] == "always",
    }
}

fn policy(v: &Value) -> ClipPolicy {
    ClipPolicy {
        loop_new_clips: v["loopNewClips"].as_bool().unwrap(),
        sync_edits_across_takes: v["syncEditsAcrossTakes"].as_bool().unwrap(),
    }
}

fn ids(names: &Names, v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| names.id(x.as_str().unwrap()))
        .collect()
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    // Sorted by their trace names: created ids are random.
    let mut roots: Vec<&String> = tl.params_by_root_track.keys().collect();
    roots.sort_by_key(|root| names.name(root));
    json!({
        "clips": tl.clips.iter().map(|c| format!(
            "{} '{}' track={} start={} length={} group={} fade=[{}, {}] src=[{}, {}] rate={} \
             rev={} loop={} takes={}",
            n(&c.id), c.name, n(&c.track_id), c.start_sec, c.length_sec,
            c.group_id.as_deref().map(n).unwrap_or_else(|| "-".into()),
            c.fade_in_sec, c.fade_out_sec, c.source_start_sec(), c.source_end_sec(),
            c.playback_rate(), c.reversed(), c.loop_enabled(), c.takes.len(),
        )).collect::<Vec<_>>(),
        "params": roots.iter().map(|root| {
            let p = &tl.params_by_root_track[*root];
            let mut extra: Vec<String> = p.extra_curves.iter()
                .map(|(k, v)| format!("{k}[{}]:{}", v.len(), runs(v, 0.0)))
                .collect();
            extra.sort();
            format!(
                "{} pitch[{}]:{} {}",
                n(root), p.pitch_edit.len(), runs(&p.pitch_edit, 0.0), extra.join(" "),
            )
        }).collect::<Vec<_>>(),
        "tracks": tl.tracks.iter().map(|t| n(&t.id)).collect::<Vec<_>>(),
        "selected": [tl.selected_track_id.as_deref().map(n), tl.selected_clip_id.as_deref().map(n)],
        "playhead_sec": tl.playhead_sec,
        "project_sec": tl.project_sec,
    })
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    let id = |key: &str| names.id(op[key].as_str().unwrap());
    let transition =
        || (!op["transition"].is_null()).then(|| split_transition_options(&op["transition"]));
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
        "patch" => {
            let patch: ClipStatePatch = serde_json::from_value(op["patch"].clone()).unwrap();
            tl.patch_clip_state(&id("clip"), patch, policy(&op["policy"]));
            Value::Null
        }
        "patches" => {
            let mut updates: Vec<BulkClipStatePatch> =
                serde_json::from_value(op["updates"].clone()).unwrap();
            for u in &mut updates {
                u.clip_id = names.id(&u.clip_id);
            }
            tl.patch_clips_state(&updates, policy(&op["policy"]));
            Value::Null
        }
        "can_split" => json!(tl.can_split_at(&id("clip"), op["sec"].as_f64().unwrap())),
        "split" => {
            let sec = op["sec"].as_f64().unwrap();
            json!(match transition() {
                Some(opts) => tl.split_clip_with_transition(&id("clip"), sec, &opts),
                None => tl.split_clip(&id("clip"), sec),
            })
        }
        "split_many" => {
            let sec = op["sec"].as_f64().unwrap();
            let clips = ids(names, &op["clips"]);
            match transition() {
                Some(opts) => tl.split_clips_at_with_transition(&clips, sec, &opts),
                None => tl.split_clips_at(&clips, sec),
            }
            Value::Null
        }
        // Test-only: puts clips in a group (`group_clips` refuses ungrouped clips, see D2a).
        "set_group" => {
            let clips = ids(names, &op["clips"]);
            for clip in tl.clips.iter_mut().filter(|c| clips.contains(&c.id)) {
                clip.group_id = Some(op["group"].as_str().unwrap().to_string());
            }
            Value::Null
        }
        "dup" => {
            let mut payload: DuplicateClipsBulkPayload =
                serde_json::from_value(op["payload"].clone()).unwrap();
            payload.source_clip_ids = payload
                .source_clip_ids
                .iter()
                .map(|c| names.id(c))
                .collect();
            if let DuplicateClipsTrackMode::ExplicitMapping { mapping } = &mut payload.track_mode {
                *mapping = mapping
                    .iter()
                    .map(|(k, v)| (names.id(k), names.id(v)))
                    .collect();
            }
            json!(tl.duplicate_clips_bulk(&payload))
        }
        "select_track" => {
            tl.select_track(&id("track"));
            Value::Null
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn clip_state_script_trace_matches_the_fixture() {
    check_trace("clip-state-trace.json", script(), seed(), run, summary);
}
