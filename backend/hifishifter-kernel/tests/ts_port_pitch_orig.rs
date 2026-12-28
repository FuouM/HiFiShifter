//! The original pitch line, replayed by the TypeScript port (stage F6): when a root needs one,
//! its content and layout keys, the assembly from the analysed curves of the clips' sources
//! (rate, loop, reverse, notes, stacked tracks), what a missing analysis leaves in the
//! parameters, and the reference curve the UI draws under a clip.
//!
//! The script puts made-up curves into the analysis cache; the TS test
//! (`frontend/src/tsBackend/kernel/pitchOrig.parity.test.ts`) keeps them in a map.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_pitch_orig` from `backend/hifishifter-kernel`.
//!
//! Only without the `onnx` feature: the script switches the models on.
#![cfg(not(feature = "onnx"))]

mod ts_port_support;

use hifishifter_kernel::events::{events, EventSink};
use hifishifter_kernel::host_inference::{self, HostModel};
use hifishifter_kernel::pitch_analysis::cache::{
    clip_pitch_cache_key, store_clip_pitch_cache, CachedClipPitch,
};
use hifishifter_kernel::pitch_analysis::clip_jobs::{
    clear_pitch_analysis_state, clip_is_analysis_candidate,
};
use hifishifter_kernel::pitch_analysis::curve::build_clip_pitch_curve;
use hifishifter_kernel::pitch_analysis::maybe_schedule_pitch_orig;
use hifishifter_kernel::pitch_editing::does_clip_need_processor_render;
use hifishifter_kernel::state::{Clip, ClipContentIdentity, PitchAnalysisAlgo, TimelineState};
use hifishifter_kernel::time_stretch::{update_runtime_stretch_settings, UserStretchAlgorithm};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, OnceLock};
use ts_port_support::{check_trace, draw, seed, Names};

#[derive(Default)]
struct Sink(Mutex<Vec<String>>);

impl EventSink for Sink {
    fn emit(&self, event: &str, _payload: Value) {
        self.0.lock().unwrap().push(event.to_string());
    }
}

fn sink() -> &'static Arc<Sink> {
    static SINK: OnceLock<Arc<Sink>> = OnceLock::new();
    SINK.get_or_init(|| {
        let sink = Arc::new(Sink::default());
        assert!(events().install(sink.clone()));
        sink
    })
}

/// A made-up analysis, exact in f32: steps of 1/16 semitone with unvoiced stretches.
fn source_curve(frames: u64, from: u64) -> Vec<f32> {
    (0..frames)
        .map(|i| {
            if (i / 50) % 5 == 4 {
                0.0
            } else {
                40.0 + ((i * 7 + from) % 320) as f32 / 16.0
            }
        })
        .collect()
}

fn hash_curve(curve: &[f32]) -> String {
    let bytes: Vec<u8> = curve.iter().flat_map(|v| v.to_le_bytes()).collect();
    blake3::hash(&bytes).to_hex().to_string()
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    let id = |key: &str| names.id(op[key].as_str().unwrap());
    match op["op"].as_str().unwrap() {
        "geom" => {
            let clip_id = id("clip");
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            for (key, v) in op["set"].as_object().unwrap() {
                match key.as_str() {
                    "playback_rate" => clip.set_playback_rate(v.as_f64().unwrap() as f32),
                    "reversed" => clip.set_reversed(v.as_bool().unwrap()),
                    "loop_enabled" => clip.set_loop_enabled(v.as_bool().unwrap()),
                    "source_start_sec" => clip.set_source_start_sec(v.as_f64().unwrap()),
                    "source_end_sec" => clip.set_source_end_sec(v.as_f64().unwrap()),
                    "duration_sec" => clip.set_duration_sec(v.as_f64()),
                    "length_sec" => clip.length_sec = v.as_f64().unwrap(),
                    "start_sec" => clip.start_sec = v.as_f64().unwrap(),
                    "muted" => clip.muted = v.as_bool().unwrap(),
                    "midi_fill_gaps" => clip.set_midi_fill_gaps(v.as_bool().unwrap()),
                    "extra_params" => {
                        clip.extra_params = serde_json::from_value(v.clone()).unwrap();
                    }
                    other => panic!("unknown field {other}"),
                }
            }
            clip.sync_take_from_flat();
            Value::Null
        }
        // Without it the content keys hold this machine's fixture folder.
        "identify" => {
            for clip in tl.clips.iter_mut().filter(|c| c.source_path().is_some()) {
                let token = format!("test://{}", names.name(&clip.id));
                clip.set_content_identity(ClipContentIdentity::from_published_token(&token));
            }
            Value::Null
        }
        "forget_params" => {
            tl.params_by_root_track.remove(&id("root"));
            Value::Null
        }
        "track" => {
            let track_id = id("track");
            let track = tl.tracks.iter_mut().find(|t| t.id == track_id).unwrap();
            if let Some(compose) = op["compose"].as_bool() {
                track.compose_enabled = compose;
            }
            if let Some(algo) = op["algo"].as_str() {
                track.pitch_analysis_algo = PitchAnalysisAlgo::from_id(algo);
            }
            Value::Null
        }
        "draw" => {
            let root = id("root");
            tl.ensure_params_for_root(&root);
            let value = op["value"].as_f64().unwrap() as f32;
            let count = op["count"].as_u64().unwrap() as usize;
            let first = op["first"].as_u64().unwrap() as usize;
            draw(
                tl,
                &root,
                op["key"].as_str().unwrap(),
                first,
                &vec![value; count],
            );
            Value::Null
        }
        "offset" => {
            let root = id("root");
            tl.ensure_params_for_root(&root);
            let entry = tl.params_by_root_track.get_mut(&root).unwrap();
            entry.pending_pitch_offset = Some(
                (0..op["count"].as_u64().unwrap())
                    .map(|i| (i % 5) as f32 * 0.25)
                    .collect(),
            );
            Value::Null
        }
        "enable" => {
            let model = HostModel {
                identity: "test".into(),
                config: String::new(),
            };
            host_inference::enable(op["model"].as_str().unwrap(), model).unwrap();
            Value::Null
        }
        "mel_stretch" => {
            let on = op["on"].as_bool().unwrap();
            update_runtime_stretch_settings(UserStretchAlgorithm::Linear, on, None, None);
            Value::Null
        }
        "analysed" => {
            let clip_id = id("clip");
            let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
            let key = clip_pitch_cache_key(clip, 5.0).unwrap();
            store_clip_pitch_cache(CachedClipPitch {
                key: key.clone(),
                midi: source_curve(op["frames"].as_u64().unwrap(), op["from"].as_u64().unwrap()),
                level: Vec::new(),
            });
            json!(key)
        }
        "forget" => {
            clear_pitch_analysis_state();
            Value::Null
        }
        "needs_render" => {
            let ids = |wanted: &dyn Fn(&Clip) -> bool| -> Vec<&str> {
                let clips = tl.clips.iter().filter(|c| wanted(c));
                clips.map(|c| c.id.as_str()).collect()
            };
            let fcpe = hifishifter_kernel::fcpe_onnx::is_available();
            json!({
                "render": ids(&|c| does_clip_need_processor_render(tl, c, c.start_sec)),
                "analysis": ids(&|c| clip_is_analysis_candidate(tl, c, fcpe)),
            })
        }
        "schedule" => {
            let root = id("root");
            sink().0.lock().unwrap().clear();
            let shared = Mutex::new(std::mem::take(tl));
            let pending = maybe_schedule_pitch_orig(&shared, &root);
            *tl = shared.into_inner().unwrap();
            json!({ "pending": pending, "events": *sink().0.lock().unwrap() })
        }
        "clip_curve" => {
            let clip_id = id("clip");
            let clip = tl.clips.iter().find(|c| c.id == clip_id).unwrap();
            build_clip_pitch_curve(tl, clip, 5.0)
                .map(|data| {
                    json!({
                        "start": data.curve_start_sec,
                        "window": data.source_window_sec,
                        "frames": data.midi_curve.len(),
                        "blake3": hash_curve(&data.midi_curve),
                    })
                })
                .into()
        }
        other => panic!("unknown op {other}"),
    }
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    tl.params_by_root_track
        .iter()
        .map(|(root, e)| {
            let line = json!({
                "content": e.pitch_orig_key,
                "layout": e.pitch_layout_key,
                "partial": e.pitch_assembly_partial,
                "adjusted": e.has_pitch_adjustment_active,
                "edited": e.pitch_edit_user_modified,
                "offsets": e.pending_pitch_offset.is_some(),
                "frames": e.pitch_orig.len(),
                "voiced": e.pitch_orig.iter().filter(|v| **v > 0.0).count(),
                "blake3": hash_curve(&e.pitch_orig),
                "edit_blake3": hash_curve(&e.pitch_edit),
            });
            (names.name(root), line)
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn script() -> Vec<Value> {
    let mut script = Vec::new();
    let mut op = |v: Value| script.push(v);
    let bus = || json!({"op": "schedule", "root": "track_bus"});
    let look = |clip: &str| json!({"op": "clip_curve", "clip": clip});
    op(json!({"op": "identify"}));
    // The seed's reference notes are enough for a line; the audio roots need none.
    op(json!({"op": "schedule", "root": "track_ref"}));
    op(json!({"op": "schedule", "root": "track_ref"}));
    op(json!({"op": "schedule", "root": "track_orphan"}));
    op(bus());
    op(json!({"op": "needs_render"}));
    // Notes: gaps, rate, reverse, loop, mute.
    op(json!({"op": "geom", "clip": "clip_ref", "set": {"midi_fill_gaps": true}}));
    op(json!({"op": "schedule", "root": "track_ref"}));
    op(json!({"op": "geom", "clip": "clip_ref", "set": {"playback_rate": 1.3, "reversed": true}}));
    op(json!({"op": "schedule", "root": "track_ref"}));
    op(look("clip_ref"));
    op(
        json!({"op": "geom", "clip": "clip_ref", "set": {"midi_fill_gaps": false,
        "loop_enabled": true, "duration_sec": 1.5, "source_start_sec": 0.25,
        "source_end_sec": 1.25, "start_sec": 0.503}}),
    );
    op(json!({"op": "schedule", "root": "track_ref"}));
    op(look("clip_ref"));
    op(json!({"op": "geom", "clip": "clip_ref", "set": {"muted": true}}));
    op(json!({"op": "schedule", "root": "track_ref"}));
    // Compose without an analysis: pending, and told once.
    op(json!({"op": "track", "track": "track_bus", "compose": true, "algo": "nsf_hifigan_onnx"}));
    op(bus());
    op(bus());
    op(look("clip_audio"));
    op(json!({"op": "geom", "clip": "clip_follow", "set": {"muted": true}}));
    op(json!({"op": "enable", "model": "fcpe"}));
    op(json!({"op": "analysed", "clip": "clip_audio", "frames": 2000, "from": 11}));
    op(bus());
    op(json!({"op": "analysed", "clip": "clip_loop", "frames": 700, "from": 90}));
    op(json!({"op": "offset", "root": "track_bus", "count": 900}));
    op(bus());
    op(bus());
    op(look("clip_audio"));
    op(look("clip_loop"));
    // The clips' geometry, at rate 1 and stretched.
    for set in [
        json!({"start_sec": 1.2345}),
        json!({"source_start_sec": 1.5, "source_end_sec": 4.5}),
        json!({"source_start_sec": -0.5}),
        json!({"reversed": true}),
        json!({"playback_rate": 1.7}),
        json!({"reversed": false}),
        json!({"source_start_sec": 1.0, "playback_rate": 0.6, "length_sec": 2.0}),
        json!({"playback_rate": 1.005}),
        json!({"source_start_sec": 9.0, "source_end_sec": 12.0, "playback_rate": 1.25}),
        json!({"source_start_sec": 1.0, "source_end_sec": 3.0, "reversed": true}),
    ] {
        op(json!({"op": "geom", "clip": "clip_audio", "set": set}));
        op(bus());
        op(look("clip_audio"));
    }
    for set in [
        json!({"loop_enabled": true, "duration_sec": 3.0, "source_start_sec": 0.5,
            "source_end_sec": 2.5}),
        json!({"reversed": true}),
        json!({"playback_rate": 1.4}),
        json!({"reversed": false}),
        json!({"duration_sec": null, "length_sec": 7.0}),
        json!({"reversed": true}),
        json!({"source_start_sec": 2.75, "source_end_sec": 1.0}),
        json!({"playback_rate": 1.0}),
    ] {
        op(json!({"op": "geom", "clip": "clip_loop", "set": set}));
        op(bus());
        op(look("clip_loop"));
    }
    // A new project length does not touch the content; a lost analysis leaves a stale line.
    op(json!({"op": "forget"}));
    op(json!({"op": "geom", "clip": "clip_audio", "set": {"start_sec": 2.0}}));
    op(bus());
    op(bus());
    op(json!({"op": "analysed", "clip": "clip_audio", "frames": 300, "from": 3}));
    op(json!({"op": "analysed", "clip": "clip_loop", "frames": 1500, "from": 5}));
    op(bus());
    // Reference notes between audio clips.
    op(json!({"op": "geom", "clip": "clip_follow", "set": {"muted": false}}));
    op(bus());
    op(json!({"op": "track", "track": "track_bus", "algo": "none"}));
    op(json!({"op": "geom", "clip": "clip_audio", "set": {"start_sec": 1.0}}));
    op(bus());
    for algo in ["world_dll", "vslib", "unknown"] {
        op(json!({"op": "track", "track": "track_bus", "algo": algo}));
        op(bus());
        op(json!({"op": "needs_render"}));
    }
    // What renders a clip with another pitch, without Compose.
    op(
        json!({"op": "track", "track": "track_orphan", "compose": false,
        "algo": "nsf_hifigan_onnx"}),
    );
    let needs = || json!({"op": "needs_render"});
    op(json!({"op": "forget_params", "root": "track_bus"}));
    op(json!({"op": "geom", "clip": "clip_audio", "set": {"playback_rate": 1.5}}));
    op(json!({"op": "geom", "clip": "clip_follow", "set": {"playback_rate": 1.0}}));
    op(
        json!({"op": "draw", "root": "track_orphan", "key": "pitch_edit", "first": 0,
        "count": 10, "value": 60.0}),
    );
    op(needs());
    op(json!({"op": "schedule", "root": "track_orphan"}));
    op(
        json!({"op": "draw", "root": "track_orphan", "key": "pitch_edit", "first": 1900,
        "count": 10, "value": 60.0}),
    );
    op(needs());
    op(json!({"op": "schedule", "root": "track_orphan"}));
    op(json!({"op": "enable", "model": "nsf_hifigan"}));
    op(needs());
    op(json!({"op": "mel_stretch", "on": false}));
    op(needs());
    op(json!({"op": "mel_stretch", "on": true}));
    op(
        json!({"op": "draw", "root": "track_bus", "key": "pitch_edit", "first": 0,
        "count": 12800, "value": 0.0}),
    );
    op(needs());
    op(json!({"op": "geom", "clip": "clip_audio", "set": {"playback_rate": 1.0}}));
    op(needs());
    op(
        json!({"op": "draw", "root": "track_bus", "key": "extra:formant_shift_cents",
        "first": 250, "count": 100, "value": 0.4}),
    );
    op(needs());
    op(
        json!({"op": "draw", "root": "track_bus", "key": "extra:formant_shift_cents",
        "first": 250, "count": 100, "value": 30.0}),
    );
    op(needs());
    op(
        json!({"op": "draw", "root": "track_bus", "key": "extra:formant_shift_cents",
        "first": 250, "count": 100, "value": 0.0}),
    );
    op(
        json!({"op": "geom", "clip": "clip_loop", "set": {"extra_params":
        {"breath_enabled": 1.0}}}),
    );
    op(needs());
    op(json!({"op": "geom", "clip": "clip_loop", "set": {"extra_params": null}}));
    op(
        json!({"op": "draw", "root": "track_bus", "key": "extra:child_pitch_offset_cents@track_vox",
        "first": 9000, "count": 5, "value": 50.0}),
    );
    op(needs());
    op(json!({"op": "draw", "root": "track_bus",
        "key": "extra:child_formant_offset_cents@track_vox2", "first": 9000, "count": 5,
        "value": 50.0}));
    op(needs());
    op(json!({"op": "track", "track": "track_bus", "compose": false}));
    op(needs());
    op(bus());
    script
}

#[test]
fn pitch_orig_trace_matches_fixture() {
    // Another test binary's settings do not reach here, but the default may change.
    update_runtime_stretch_settings(UserStretchAlgorithm::Linear, true, None, None);
    check_trace("pitch-orig-trace.json", script(), seed(), run, summary);
}
