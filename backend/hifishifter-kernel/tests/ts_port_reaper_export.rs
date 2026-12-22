//! The REAPER clipboard export, replayed by the TypeScript port (stage E3): per-clip curve
//! views (`build_clip_export_curves`: volume / pan overrides, pitch offsets with child-track
//! degree and cent offsets, unvoiced filling in every mode, the pending-offset fallback) and
//! `build_reaper_clipboard` (takes, sections, reverse and loop encodings, MIDI events, fades,
//! the take PITCHENV and ENVSEG track segments over the tempo map).
//!
//! The `v4-midi-legacy` project is opened and a fixed script runs on it. Setup ops write
//! curves (`curve`, including the unserialized `dyn_orig` and `pending_pitch_offset`), patch
//! clips, takes and tracks through their JSON form (`patch`), set a tempo-point scale (and
//! position) and the
//! unvoiced fill mode. `export` returns the clipboard text and counts. Every step records its
//! result and the blake3 hash of the whole state.
//!
//! The TS test (`frontend/src/tsBackend/kernel/interchange/reaper/export.parity.test.ts`)
//! replays the script from the same file and must produce the same results and hashes.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_reaper_export`.

mod ts_port_support;

use hifishifter_kernel::interchange::reaper::export::{
    build_clip_export_curves, build_reaper_clipboard, ClipExportCurves,
};
use hifishifter_kernel::state::{Clip, TimelineState, Track};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use ts_port_support::{check_trace, seed, Names};

/// `[count, start, step]` runs, concatenated: value `i` of a run is `start + step * i` (f32).
fn values(segments: &Value) -> Vec<f32> {
    let mut out = Vec::new();
    for seg in segments.as_array().unwrap() {
        let count = seg[0].as_f64().unwrap() as usize;
        let start = seg[1].as_f64().unwrap();
        let step = seg[2].as_f64().unwrap();
        out.extend((0..count).map(|i| (start + step * i as f64) as f32));
    }
    out
}

fn curve(op: &Value, s: &[[f64; 3]]) -> Value {
    let mut op = op.clone();
    op["segments"] = json!(s);
    op
}

fn script() -> Vec<Value> {
    let bus = json!({"op": "curve", "root": "track_bus", "first": 0});
    let at = |key: &str| {
        let mut v = bus.clone();
        v["key"] = json!(key);
        v
    };
    vec![
        // ── curves on the bus root (frames of 5 ms; clip_audio covers 200..800) ──
        curve(
            &at("pitch_orig"),
            &[
                [180.0, 0.0, 0.0],
                [120.0, 60.0, 0.01],
                [4.0, 0.0, 0.0],
                [80.0, 61.5, 0.0],
                [40.0, 0.0, 0.0],
                [90.0, 61.0, -0.003],
                [30.0, 0.0, 0.0],
                [160.0, 59.0, 0.02],
                [500.0, 60.0, 0.0],
            ],
        ),
        curve(
            &at("pitch_edit"),
            &[
                [180.0, 0.0, 0.0],
                [120.0, 62.0, 0.0],
                [4.0, 0.0, 0.0],
                [80.0, 61.0, 0.005],
                [40.0, 0.0, 0.0],
                [60.0, 61.5, 0.0],
                [30.0, 0.0, 0.0],
                [30.0, 58.0, 0.0],
                [160.0, 59.5, 0.02],
                [500.0, 64.0, -0.004],
            ],
        ),
        curve(
            &at("dyn_orig"),
            &[
                [384.0, 0.5, 0.0],
                [40.0, 0.001, 0.0],
                [90.0, 0.5, 0.0],
                [30.0, 0.2, 0.0],
                [660.0, 0.4, 0.0],
            ],
        ),
        curve(
            &at("extra:volume"),
            &[[250.0, 1.0, 0.0], [300.0, 1.0, -0.002], [300.0, 0.4, 0.004]],
        ),
        curve(
            &at("extra:pan"),
            &[[400.0, 0.0, 0.0], [200.0, -0.5, 0.0], [100.0, 0.25, 0.0]],
        ),
        // ── exports ──
        json!({"op": "export", "clips": ["clip_audio"]}),
        json!({"op": "patch", "kind": "track", "id": "track_bus", "patch": {"compose_enabled": true}}),
        json!({"op": "fill", "mode": "zero"}),
        json!({"op": "export", "clips": ["clip_audio", "clip_loop"]}),
        json!({"op": "fill", "mode": "hold"}),
        json!({"op": "export", "clips": ["clip_audio", "clip_loop"]}),
        json!({"op": "fill", "mode": "dry"}),
        json!({"op": "export", "clips": ["clip_audio"]}),
        json!({"op": "fill", "mode": "bridge"}),
        json!({"op": "export", "clips": ["clip_loop", "clip_ref", "clip_bend", "missing",
                                         "clip_follow", "clip_audio", "clip_loop", "clip_collapsed"]}),
        // ── child-track offsets: degrees on track_vox, cents on track_vox2, a scale change ──
        curve(
            &at("extra:child_pitch_offset_degrees@track_vox"),
            &[[300.0, 0.0, 0.0], [200.0, 1.0, 0.0], [100.0, -2.5, 0.0]],
        ),
        curve(
            &at("extra:child_pitch_offset_cents@track_vox2"),
            &[[1600.0, 35.0, 0.0]],
        ),
        curve(
            &at("extra:child_pitch_offset_degrees@track_vox2"),
            &[[1400.0, 0.0, 0.0], [200.0, 1.5, 0.0]],
        ),
        json!({"op": "scale", "point": 0, "scale": {"key": "Eb"}}),
        json!({"op": "scale", "point": 1, "position": 2.75,
               "scale": {"notes": [13, 3, 6, 8, 10, 3]}}),
        json!({"op": "export", "clips": ["clip_audio", "clip_loop"]}),
        // ── take and clip shapes ──
        json!({"op": "patch", "kind": "take", "id": "clip_audio", "take": "take_a", "patch": {
            "reversed": true, "duration_sec": 6.0, "source_start_sec": 0.5, "source_end_sec": 3.5}}),
        json!({"op": "patch", "kind": "take", "id": "clip_audio", "take": "take_b", "patch": {
            "reversed": true, "loop_enabled": true, "duration_sec": 2.0, "source_end_sec": 5.25,
            "channel_mode": 3, "gain": 0.5}}),
        json!({"op": "patch", "kind": "clip", "id": "clip_audio", "patch": {
            "clip_playback_rate": 1.5, "fade_in_sec": 0.25, "fade_in_shape": 2.0,
            "fade_out_sec": 0.1, "auto_fade_out_sec": 0.05, "fade_out_dir": -0.5,
            "muted": true, "snap_offset_sec": 0.125, "clip_gain": 0.75}}),
        json!({"op": "export", "clips": ["clip_audio"]}),
        json!({"op": "patch", "kind": "clip", "id": "clip_audio", "patch": {"active_take_id": "take_b"}}),
        json!({"op": "export", "clips": ["clip_audio"]}),
        json!({"op": "patch", "kind": "take", "id": "clip_loop", "take": "take_loop", "patch": {
            "source_start_sec": -0.75, "source_end_sec": 0.0, "duration_sec": null,
            "duration_frames": 96000, "source_sample_rate": 48000, "playback_rate": 0.8,
            "source_path": "media/Clip.FLAC"}}),
        json!({"op": "patch", "kind": "take", "id": "clip_loop", "take": "take_loop", "patch": {
            "reversed": true}}),
        json!({"op": "export", "clips": ["clip_loop"]}),
        // ── the pending-offset fallback (no pitch_orig on track_ref) and odd sources ──
        json!({"op": "patch", "kind": "clip", "id": "clip_collapsed", "patch": {"track_id": "track_ref"}}),
        json!({"op": "patch", "kind": "track", "id": "track_ref", "patch": {"compose_enabled": true, "volume": 20.0}}),
        curve(
            &json!({"op": "curve", "root": "track_ref", "first": 1800, "key": "extra:volume"}),
            &[[200.0, 0.5, 0.0]],
        ),
        curve(
            &json!({"op": "curve", "root": "track_ref", "first": 1790, "key": "pending"}),
            &[[60.0, 0.0, 0.05], [100.0, -1.0, 0.0]],
        ),
        json!({"op": "patch", "kind": "take", "id": "clip_collapsed", "take": "take_c", "patch": {
            "source_path": "c.Flac"}}),
        json!({"op": "export", "clips": ["clip_collapsed"]}),
        json!({"op": "patch", "kind": "take", "id": "clip_collapsed", "take": "take_c", "patch": {
            "source_path": "c.ogg"}}),
        json!({"op": "export", "clips": ["clip_collapsed", "clip_ref"]}),
        json!({"op": "patch", "kind": "take", "id": "clip_collapsed", "take": "take_c", "patch": {
            "source_path": "  "}}),
        json!({"op": "export", "clips": ["clip_collapsed", "missing"]}),
        json!({"op": "export", "clips": []}),
    ]
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    json!({
        "clips": tl.clips.iter().map(|c| format!(
            "{} track={} active={:?}", names.name(&c.id), names.name(&c.track_id), c.active_take_id,
        )).collect::<Vec<_>>(),
    })
}

/// JSON-merges `patch` into `target` through serde.
fn merge<T: serde::Serialize + serde::de::DeserializeOwned>(target: &mut T, patch: &Value) {
    let mut v = serde_json::to_value(&*target).unwrap();
    for (k, x) in patch.as_object().unwrap() {
        v[k] = x.clone();
    }
    *target = serde_json::from_value(v).unwrap();
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "curve" => {
            let root = names.id(op["root"].as_str().unwrap());
            let first = op["first"].as_u64().unwrap() as usize;
            let vals = values(&op["segments"]);
            let entry = tl.params_by_root_track.entry(root).or_default();
            let key = op["key"].as_str().unwrap();
            let (curve, pad): (&mut Vec<f32>, f32) = match key {
                "pitch_orig" => (&mut entry.pitch_orig, 0.0),
                "pitch_edit" => (&mut entry.pitch_edit, 0.0),
                "dyn_orig" => (&mut entry.dyn_orig, 0.0),
                "pending" => (entry.pending_pitch_offset.get_or_insert_with(Vec::new), 0.0),
                other => {
                    let k = other.strip_prefix("extra:").unwrap();
                    let pad = if k == "volume" { 1.0 } else { 0.0 };
                    (entry.extra_curves.entry(k.to_string()).or_default(), pad)
                }
            };
            if curve.len() < first + vals.len() {
                curve.resize(first + vals.len(), pad);
            }
            curve[first..first + vals.len()].copy_from_slice(&vals);
            Value::Null
        }
        "patch" => {
            let id = names.id(op["id"].as_str().unwrap());
            match op["kind"].as_str().unwrap() {
                "track" => {
                    let track: &mut Track = tl.tracks.iter_mut().find(|t| t.id == id).unwrap();
                    merge(track, &op["patch"]);
                }
                "clip" => {
                    let clip: &mut Clip = tl.clips.iter_mut().find(|c| c.id == id).unwrap();
                    merge(clip, &op["patch"]);
                    clip.normalize_takes();
                }
                "take" => {
                    let clip: &mut Clip = tl.clips.iter_mut().find(|c| c.id == id).unwrap();
                    let take_id = op["take"].as_str().unwrap();
                    let take = clip.takes.iter_mut().find(|t| t.id == take_id).unwrap();
                    merge(take, &op["patch"]);
                    clip.normalize_takes();
                }
                other => panic!("unknown patch kind {other}"),
            }
            Value::Null
        }
        "scale" => {
            let index = op["point"].as_u64().unwrap() as usize;
            let points = tl.tempo_map.as_mut().unwrap();
            points[index].scale = Some(serde_json::from_value(op["scale"].clone()).unwrap());
            if let Some(position) = op["position"].as_f64() {
                points[index].position_sec = position;
            }
            Value::Null
        }
        "fill" => {
            hifishifter_kernel::config::set_unvoiced_pitch_policy(op["mode"].as_str().unwrap());
            Value::Null
        }
        "export" => {
            let ids: Vec<String> = op["clips"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| names.id(v.as_str().unwrap()))
                .collect();
            // As the app's copy command: curves for every listed clip that exists.
            let curves: BTreeMap<String, ClipExportCurves> = ids
                .iter()
                .filter_map(|id| {
                    tl.clips
                        .iter()
                        .find(|c| &c.id == id)
                        .map(|clip| (clip.id.clone(), build_clip_export_curves(tl, clip)))
                })
                .collect();
            match build_reaper_clipboard(tl, &ids, &curves) {
                Ok(r) => json!({
                    "text": String::from_utf8_lossy(&r.bytes),
                    "exported": r.exported_clip_count,
                    "skipped": r.skipped_clip_count,
                    "tracks": r.track_count,
                }),
                Err(error) => json!({ "error": error }),
            }
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn reaper_export_trace_matches_fixture() {
    let _guard = hifishifter_kernel::config::channel_policy_test_guard();
    let original = hifishifter_kernel::config::unvoiced_pitch_policy();
    hifishifter_kernel::config::set_unvoiced_pitch_policy("bridge");
    check_trace("reaper-export-trace.json", script(), seed(), run, summary);
    hifishifter_kernel::config::set_unvoiced_pitch_policy(original.as_name());
}
