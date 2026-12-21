//! Clip glue, replayed by the TypeScript port (stage D2c-6): `glue_bake_plan` (what a bake
//! renders, or nothing for an invalid selection or pitch-reference blocks) and
//! `TimelineState::glue_clips` with and without a baked source (audio glue keeps the first
//! clip's source over the merged span when the bake fails; pitch-reference blocks merge their
//! notes with rests in the gaps).
//!
//! The bake itself (`editor::glue::bake_glue`, an offline mix) is stage F: the script hands the
//! baked file's info in, as the TS session's `SessionHost.bakeGlue` does. The TS test is
//! `frontend/src/tsBackend/session/glueCommands.parity.test.ts`.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_glue` from `backend/hifishifter-kernel`.

mod ts_port_support;

use hifishifter_kernel::audio_utils::WavInfo;
use hifishifter_kernel::state::{BakedGlueSource, TimelineState};
use serde_json::{json, Value};
use std::path::PathBuf;
use ts_port_support::{check_trace, seed, Names};

fn ids(names: &Names, v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|c| names.id(c.as_str().unwrap()))
        .collect()
}

fn baked(v: &Value) -> Option<BakedGlueSource> {
    if v.is_null() {
        return None;
    }
    let info = v.get("info").filter(|i| !i.is_null()).map(|i| WavInfo {
        sample_rate: i["sample_rate"].as_u64().unwrap() as u32,
        total_frames: i["total_frames"].as_u64().unwrap(),
        duration_sec: i["duration_sec"].as_f64().unwrap(),
        channels: i["channels"].as_u64().unwrap() as u16,
        waveform_preview: i["preview"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap() as f32)
            .collect(),
    });
    Some(BakedGlueSource {
        path: PathBuf::from(v["path"].as_str().unwrap()),
        info,
    })
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "geom" => {
            let clip_id = names.id(op["clip"].as_str().unwrap());
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            for (key, v) in op["set"].as_object().unwrap() {
                match key.as_str() {
                    "start_sec" => clip.start_sec = v.as_f64().unwrap(),
                    "length_sec" => clip.length_sec = v.as_f64().unwrap(),
                    "track_id" => clip.track_id = names.id(v.as_str().unwrap()),
                    "loop_enabled" => clip.set_loop_enabled(v.as_bool().unwrap()),
                    "group_id" => clip.group_id = v.as_str().map(str::to_string),
                    other => panic!("unknown field {other}"),
                }
            }
            clip.sync_take_from_flat();
            Value::Null
        }
        "glue" => {
            let clip_ids = ids(names, &op["clips"]);
            let plan = tl.glue_bake_plan(&clip_ids).map(|p| {
                let mut clips: Vec<String> = p.clip_ids.iter().map(|id| names.name(id)).collect();
                clips.sort();
                json!({
                    "track": names.name(&p.track_id),
                    "start_sec": p.start_sec,
                    "end_sec": p.end_sec,
                    "clips": clips,
                })
            });
            let source = if plan.is_some() {
                baked(&op["baked"])
            } else {
                None
            };
            tl.glue_clips(&clip_ids, source);
            json!({ "plan": plan })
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
                "{} on {} {}+{} src={:?} takes={} notes={} {}",
                n(&c.id), n(&c.track_id), c.start_sec, c.length_sec,
                c.source_path().as_deref().map(|p| p.rsplit('/').next().unwrap().to_string()),
                c.takes.len(), notes.len(),
                notes.iter().take(8).map(|e| format!("[{}..{} {}]", e.start_sec, e.end_sec, e.note))
                    .collect::<Vec<_>>().join(""),
            )
        }).collect::<Vec<_>>(),
        "selected": tl.selected_clip_id.as_deref().map(n),
        "project_sec": tl.project_sec,
    })
}

fn script() -> Vec<Value> {
    let info = json!({"sample_rate": 44100, "total_frames": 176400, "duration_sec": 4.0,
                      "channels": 2, "preview": [0.0, 0.25, -0.5, 1.0]});
    vec![
        // Fewer than two live clips, or clips on two tracks: nothing.
        json!({"op": "glue", "clips": ["clip_audio"], "baked": null}),
        json!({"op": "glue", "clips": ["clip_audio", "no_such"], "baked": null}),
        json!({"op": "glue", "clips": ["clip_audio", "clip_loop"], "baked": null}),
        // Audio glue whose bake failed: the first clip's source over the merged span.
        json!({"op": "geom", "clip": "clip_audio", "set": {"group_id": "g-1",
               "loop_enabled": true}}),
        json!({"op": "glue", "clips": ["clip_follow", "clip_audio"], "baked": null}),
        // Two audio clips moved next to each other on one track, glued with a bake.
        json!({"op": "geom", "clip": "clip_collapsed", "set": {"track_id": "track_vox2",
               "start_sec": 7.5, "length_sec": 3.25}}),
        json!({"op": "glue", "clips": ["clip_loop", "clip_collapsed"], "baked": {
            "path": "/tmp/hfs/glue_0001.wav", "info": info}}),
        // No clips.
        json!({"op": "glue", "clips": [], "baked": null}),
        // Pitch-reference glue: the blocks' notes merged, gaps filled with rests.
        // (A gap under 1 ms gets no rest; pitch glue keeps the first block's group.)
        json!({"op": "geom", "clip": "clip_bend", "set": {"start_sec": 2.5005}}),
        json!({"op": "geom", "clip": "clip_ref", "set": {"group_id": "g-2"}}),
        json!({"op": "glue", "clips": ["clip_ref", "clip_bend"], "baked": {
            "path": "/tmp/hfs/never.wav", "info": null}}),
    ]
}

fn script_no_info() -> Vec<Value> {
    vec![
        json!({"op": "geom", "clip": "clip_follow", "set": {"start_sec": 63.75,
               "length_sec": 0.5}}),
        json!({"op": "glue", "clips": ["clip_audio", "clip_follow"], "baked": {
            "path": "/tmp/hfs/glue_0002.wav", "info": null}}),
    ]
}

#[test]
fn glue_trace_matches_fixture() {
    check_trace("glue-trace.json", script(), seed(), run, summary);
}

#[test]
fn glue_without_info_trace_matches_fixture() {
    check_trace(
        "glue-no-info-trace.json",
        script_no_info(),
        seed(),
        run,
        summary,
    );
}
