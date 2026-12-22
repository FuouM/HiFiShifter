//! The project fragment helpers replayed by the TypeScript port (stage E5b): copies (clip,
//! track and project fragments, their MessagePack bytes) and pastes (decode + merge in both
//! placements, with and without an anchor) on the `v4-midi-legacy` seed, whose track tree has
//! a bus with two children, a root of its own and an orphan.
//!
//! The copied fragment is kept as bytes between steps, so every paste decodes what the last
//! copy encoded. The copy of the seed's MIDI clips records the blake3 of the bytes (the TS
//! encoder must write the same MessagePack); other copies hold random ids, a `HashMap` the
//! encoder writes in iteration order or absolute fixture paths, so they record their contents
//! only, and the pastes check that the bytes decode to the same state.
//!
//! Each step records the result, a short summary and the blake3 hash of the whole state. The
//! TS test (`frontend/src/tsBackend/kernel/projectFragment.parity.test.ts`) replays the script
//! and must produce the same results and hashes. Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --lib project_fragment::ts_port`
//! from `backend/src-tauri`.

#[path = "../../../hifishifter-kernel/tests/ts_port_support/mod.rs"]
mod ts_port_support;

use super::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use ts_port_support::{check_trace, draw, seed, Names};

thread_local! {
    /// The last copy's bytes: what the next paste decodes.
    static SLOT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn slot() -> Vec<u8> {
    SLOT.with(|s| s.borrow().clone())
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect()
}

fn script() -> Vec<Value> {
    let paste = |anchor: Value, placement: &str| json!({"op": "paste", "anchor": anchor, "placement": placement});
    vec![
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 190,
               "values": [60.0, 60.5, 61.0, 61.5, 62.0, 0.0, 63.0]}),
        json!({"op": "draw", "root": "track_bus", "key": "extra:volume", "first": 1195,
               "values": [0.5, 0.25, 0.75]}),
        json!({"op": "draw", "root": "track_ref", "key": "extra:breath_gain", "first": 395,
               "values": [0.4, 0.6, 0.8]}),
        json!({"op": "draw", "root": "track_ref", "key": "tension_edit", "first": 795,
               "values": [0.1, 0.2]}),
        json!({"op": "group", "clips": ["clip_follow", "clip_loop"], "group": "g1",
               "disabled": true}),
        // Every clip of two roots, in timeline order: promoted to a fragment of both roots.
        json!({"op": "copy_clips", "clips": ["clip_collapsed", "clip_bend", "clip_ref"],
               "hash": false}),
        paste(json!(30.0), "append_at_end"),
        // Every clip of track_ref: promoted to a tracks fragment of that root.
        json!({"op": "copy_clips", "clips": ["clip_bend", "clip_ref"], "hash": true}),
        paste(Value::Null, "append_at_end"),
        // A clip selection that leaves clip_loop out: a clips fragment with linked slices.
        // Its linked extra curves are a `HashMap` the encoder writes in iteration order, so
        // the bytes vary from run to run: the curves are pinned one by one instead.
        json!({"op": "copy_clips", "clips": ["clip_follow", "clip_audio", "clip_follow"],
               "hash": false}),
        paste(json!("playhead"), "selected_tracks_relative"),
        json!({"op": "select", "track": "track_ref", "playhead": 20.0}),
        paste(json!("playhead"), "selected_tracks_relative"),
        json!({"op": "select", "track": "track_vox2", "playhead": 2.0}),
        paste(json!(0.0), "selected_tracks_relative"),
        // Audio clips carry the fixture folder's absolute path: their bytes are not pinned.
        json!({"op": "copy_clips", "clips": ["clip_loop", "clip_follow"], "hash": false}),
        paste(json!(40.0), "append_at_end"),
        // A paste before zero: the clips are clamped.
        paste(json!(-3.0), "append_at_end"),
        // A child track: its bus root and params come along.
        json!({"op": "copy_tracks", "tracks": ["track_vox"], "hash": false}),
        paste(json!(10.0), "append_at_end"),
        // A shift of a fractional frame count: rounded half away from zero.
        paste(json!(1.2347), "append_at_end"),
        json!({"op": "select", "track": "track_ref", "playhead": 1.0}),
        paste(json!("playhead"), "selected_tracks_relative"),
        json!({"op": "copy_tracks", "tracks": ["track_orphan", "track_ref"], "hash": false}),
        paste(json!(5.0), "selected_tracks_relative"),
        json!({"op": "copy_tracks", "tracks": [], "hash": false}),
        json!({"op": "copy_tracks", "tracks": ["nope"], "hash": false}),
        json!({"op": "copy_clips", "clips": ["nope"], "hash": false}),
        json!({"op": "copy_project", "hash": false}),
        paste(Value::Null, "append_at_end"),
        json!({"op": "decode_version", "version": 3}),
        json!({"op": "decode_version", "version": 1}),
        json!({"op": "decode_bytes", "hex": "c1"}),
        json!({"op": "decode_bytes", "hex": "81a76b696e64a5636c697073"}),
    ]
}

/// `len:blake3` of a curve's little-endian f32 bytes.
fn curve_hash(curve: &[f32]) -> String {
    let bytes: Vec<u8> = curve.iter().flat_map(|v| v.to_le_bytes()).collect();
    format!("{}:{}", curve.len(), blake3::hash(&bytes).to_hex())
}

fn fragment_value(fragment: &ProjectFragment, bytes: &[u8], hash: bool) -> Value {
    // In track order: the keys are random ids for pasted tracks.
    let params: Vec<&String> = fragment
        .timeline
        .tracks
        .iter()
        .map(|t| &t.id)
        .filter(|id| fragment.timeline.params_by_root_track.contains_key(*id))
        .collect();
    json!({
        "kind": fragment.kind,
        "version": fragment.version,
        "source": fragment.source_project_name,
        "tracks": fragment.timeline.tracks.iter().map(|t| &t.id).collect::<Vec<_>>(),
        "clips": fragment.timeline.clips.iter().map(|c| &c.id).collect::<Vec<_>>(),
        "linked": fragment
            .linked_params_by_clip
            .iter()
            .map(|(clip, linked)| {
                let mut extra: Vec<(&String, &Vec<f32>)> = linked.extra_curves.iter().collect();
                extra.sort_by_key(|(k, _)| *k);
                json!({
                    "clip": clip,
                    "frame_period_ms": linked.frame_period_ms,
                    "pitch_edit": curve_hash(&linked.pitch_edit),
                    "tension_edit": curve_hash(&linked.tension_edit),
                    "extra": extra
                        .into_iter()
                        .map(|(k, v)| json!([k, curve_hash(v)]))
                        .collect::<Vec<_>>(),
                })
            })
            .collect::<Vec<_>>(),
        "params": params,
        "project_sec": fragment.timeline.project_sec,
        "next_track_order": fragment.timeline.next_track_order,
        "bytes": if hash {
            json!(blake3::hash(bytes).to_hex().to_string())
        } else {
            Value::Null
        },
    })
}

fn copied(result: Result<ProjectFragment, String>, hash: bool) -> Value {
    match result {
        Ok(fragment) => {
            let bytes = fragment.encode().unwrap();
            let value = fragment_value(&fragment, &bytes, hash);
            SLOT.with(|s| *s.borrow_mut() = bytes);
            value
        }
        Err(error) => json!({ "error": error }),
    }
}

fn run(tl: &mut TimelineState, _names: &Names, op: &Value) -> Value {
    let hash = op["hash"].as_bool().unwrap_or(false);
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
                op["root"].as_str().unwrap(),
                op["key"].as_str().unwrap(),
                op["first"].as_u64().unwrap() as usize,
                &values,
            );
            Value::Null
        }
        "group" => {
            let group = op["group"].as_str().unwrap().to_string();
            for id in ids(&op["clips"]) {
                if let Some(clip) = tl.clips.iter_mut().find(|c| c.id == id) {
                    clip.group_id = Some(group.clone());
                }
            }
            if op["disabled"].as_bool().unwrap() {
                tl.disabled_group_ids.insert(group);
            }
            Value::Null
        }
        "select" => {
            tl.selected_track_id = Some(op["track"].as_str().unwrap().to_string());
            tl.playhead_sec = op["playhead"].as_f64().unwrap();
            Value::Null
        }
        "copy_clips" => copied(
            build_clip_fragment(tl, &ids(&op["clips"]), "Source".to_string()),
            hash,
        ),
        "copy_tracks" => copied(
            build_track_fragment(tl, &ids(&op["tracks"]), "Source".to_string()),
            hash,
        ),
        "copy_project" => copied(
            Ok(build_project_fragment(tl.clone(), "Whole".to_string())),
            hash,
        ),
        "paste" => {
            let fragment = ProjectFragment::decode(&slot()).unwrap();
            let anchor_sec = match &op["anchor"] {
                Value::Null => None,
                Value::String(_) => Some(tl.playhead_sec.max(0.0)),
                v => Some(v.as_f64().unwrap()),
            };
            let track_placement = match op["placement"].as_str().unwrap() {
                "append_at_end" => FragmentTrackPlacement::AppendAtEnd,
                _ => FragmentTrackPlacement::SelectedTracksRelative,
            };
            let merge = merge_project_fragment(
                tl,
                &fragment,
                FragmentMergeOptions {
                    anchor_sec,
                    track_placement,
                },
            )
            .unwrap();
            json!({
                "created_track_ids": merge.created_track_ids,
                "created_clip_ids": merge.created_clip_ids,
                "imported_track_count": merge.imported_track_count,
                "imported_clip_count": merge.imported_clip_count,
            })
        }
        "decode_version" => {
            let mut fragment = ProjectFragment::decode(&slot()).unwrap();
            fragment.version = op["version"].as_u64().unwrap() as u32;
            match ProjectFragment::decode(&fragment.encode().unwrap()) {
                Ok(f) => json!({ "ok": true, "version": f.version }),
                Err(error) => json!({ "error": error }),
            }
        }
        "decode_bytes" => {
            let hex = op["hex"].as_str().unwrap();
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            // rmp_serde's error texts are not ported; only the outcome is compared.
            json!({ "ok": ProjectFragment::decode(&bytes).is_ok() })
        }
        other => panic!("unknown op {other}"),
    }
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    let mut roots: Vec<String> = tl.params_by_root_track.keys().map(|k| n(k)).collect();
    roots.sort();
    json!({
        "tracks": tl.tracks.iter().map(|t| format!(
            "{} '{}' parent={} order={} compose={}",
            n(&t.id), t.name, t.parent_id.as_deref().map(n).unwrap_or_default(), t.order,
            t.compose_enabled,
        )).collect::<Vec<_>>(),
        "clips": tl.clips.iter().map(|c| format!(
            "{} '{}' track={} start={} length={} group={}",
            n(&c.id), c.name, n(&c.track_id), c.start_sec, c.length_sec,
            c.group_id.as_deref().map(n).unwrap_or_default(),
        )).collect::<Vec<_>>(),
        "roots": roots,
        "selected": tl.selected_track_id.as_deref().map(n),
        "playhead": tl.playhead_sec,
        "project_sec": tl.project_sec,
        "next_track_order": tl.next_track_order,
        "disabled_groups": tl.disabled_group_ids.len(),
    })
}

#[test]
fn project_fragment_trace_matches_fixture() {
    check_trace(
        "project-fragment-trace.json",
        script(),
        seed(),
        run,
        summary,
    );
}
