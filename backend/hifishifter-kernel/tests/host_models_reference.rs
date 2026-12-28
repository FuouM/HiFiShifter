//! Reference of the wasm module with the real models: what the native build makes of the same
//! input. `frontend/src/tsBackend/dsp/models.parity.test.ts` runs the module with
//! onnxruntime-web and compares.
//!
//! Needs the FCPE and NSF-HiFiGAN models; passes without them. Regenerate after an intended DSP
//! or model change with
//! `HFS_UPDATE_DSP_WASM_REFERENCE=1 cargo test -p hifishifter-kernel --test host_models_reference`.
#![cfg(feature = "onnx")]

use hifishifter_kernel::encode::OutputSpec;
use hifishifter_kernel::gain::GainScope;
use hifishifter_kernel::mixdown::{
    render_mixdown_with_pcm, MixdownOptions, MixdownPcm, SourceIdentity,
};
use hifishifter_kernel::pitch_analysis::clip_analysis::analyze_source_pitch_and_level;
use hifishifter_kernel::state::TimelineState;
use hifishifter_kernel::streaming_pitch::SampleSource;
use hifishifter_kernel::time_stretch::UserStretchAlgorithm;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

const RATE: u32 = 44_100;
const ID: &str = "mem://voice.wav";
const SOURCE_SEC: f64 = 6.5;
const FP: f64 = 5.0;
/// Every how many samples of a mix the fixture keeps one. Odd: both channels take turns.
const SAMPLE_STEP: usize = 401;

/// 0.3 s of silence, then eight harmonics of a 220 Hz voice with vibrato.
fn voice() -> Vec<f32> {
    let mut phase = 0.0f64;
    (0..(SOURCE_SEC * f64::from(RATE)) as usize)
        .map(|i| {
            let t = i as f64 / f64::from(RATE);
            let hz = 220.0 * 2f64.powf(0.5 * (std::f64::consts::TAU * 5.0 * t).sin() / 12.0);
            phase += std::f64::consts::TAU * hz / f64::from(RATE);
            if t < 0.3 {
                return 0.0;
            }
            let sum: f64 = (1..=8)
                .map(|h| (f64::from(h) * phase).sin() / f64::from(h))
                .sum();
            (0.2 * sum) as f32
        })
        .collect()
}

struct Memory(Vec<f32>);

impl SampleSource for Memory {
    fn for_each_block(
        &mut self,
        on_block: &mut dyn FnMut(&[f32], u32, u16) -> Result<(), String>,
    ) -> Result<(), String> {
        on_block(&self.0, RATE, 1)
    }
}

/// The whole voice 4 semitones up, from the analysed curve.
fn scene(midi: &[f32], rate: f64) -> Value {
    let length = SOURCE_SEC / rate;
    let frames = (length * 1000.0 / FP).ceil() as usize;
    let orig: Vec<f32> = (0..frames)
        .map(|i| {
            midi.get((i as f64 * rate).round() as usize)
                .copied()
                .unwrap_or(0.0)
        })
        .collect();
    let edit: Vec<f32> = orig
        .iter()
        .map(|v| if *v > 0.0 { v + 4.0 } else { 0.0 })
        .collect();
    json!({
        "bpm": 120.0, "project_sec": length,
        "tracks": [{"id": "a", "name": "a", "order": 0, "muted": false, "solo": false,
            "volume": 1.0, "compose_enabled": true, "color": "#000000",
            "pitch_analysis_algo": "nsf_hifigan_onnx"}],
        "clips": [{
            "id": "sung", "track_id": "a", "name": "sung", "start_sec": 0.0,
            "length_sec": length, "color": "#000000", "active_take_id": "t",
            "takes": [{"id": "t", "name": "t", "source_path": ID, "duration_sec": SOURCE_SEC,
                "source_start_sec": 0.0, "source_end_sec": SOURCE_SEC, "playback_rate": rate}],
        }],
        "params_by_root_track": {"a": {
            "frame_period_ms": FP, "pitch_orig": orig, "pitch_edit": edit,
            "pitch_edit_user_modified": true,
        }},
    })
}

fn mix(timeline: &Value) -> Vec<f32> {
    let mut timeline: TimelineState = serde_json::from_value(timeline.clone()).unwrap();
    timeline.normalize_clip_takes();
    let identity = SourceIdentity {
        version: 1,
        stamp: 0,
    };
    let pcm = MixdownPcm::whole(RATE, 1, voice(), identity);
    let options = MixdownOptions {
        sample_rate: RATE,
        start_sec: 0.0,
        end_sec: None,
        stretch: UserStretchAlgorithm::Signalsmith.to_runtime(),
        apply_pitch_edit: true,
        output: OutputSpec::wav_32f(),
        cancel_flag: None,
        progress: None,
        gain_scope: GainScope::AppOwned,
        cache_stats: None,
    };
    let sources = HashMap::from([(ID.to_string(), pcm)]);
    render_mixdown_with_pcm(&timeline, options, &sources)
        .unwrap()
        .3
}

fn largest_difference(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max)
}

fn numbers(value: &Value) -> Vec<f64> {
    let values = value.as_array().unwrap().iter();
    values.map(|v| v.as_f64().unwrap()).collect()
}

#[test]
fn native_models_match_the_pinned_fixture() {
    // No results of an earlier run, and none left for the app.
    let cache = concat!(env!("CARGO_TARGET_TMPDIR"), "/reference-cache");
    let _ = std::fs::remove_dir_all(cache);
    std::env::set_var("HIFISHIFTER_PLUGIN_CACHE_DIR", cache);
    let models = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../src-tauri/resources/models");
    if !models.join("fcpe/fcpe.onnx").is_file()
        || !models.join("nsf_hifigan/pc_nsf_hifigan.onnx").is_file()
    {
        eprintln!("skipped: the models are not in {}", models.display());
        return;
    }
    // The fixture is the CPU's: other devices round differently.
    hifishifter_kernel::vocoder_ort_session::set_runtime_ep_override(Some("cpu".to_string()));
    let analysis = analyze_source_pitch_and_level(&mut Memory(voice()), FP).unwrap();
    let scenes: Vec<Value> = [1.0, 0.8]
        .into_iter()
        .map(|rate| {
            let timeline = scene(&analysis.midi, rate);
            let samples = mix(&timeline);
            let kept: Vec<f32> = samples.iter().step_by(SAMPLE_STEP).copied().collect();
            json!({"rate": rate, "timeline": timeline, "outputLen": samples.len(),
                "samples": kept})
        })
        .collect();
    let actual = json!({
        "source": {"id": ID, "sampleRate": RATE, "seconds": SOURCE_SEC},
        "framePeriodMs": FP, "sampleStep": SAMPLE_STEP,
        "midi": analysis.midi, "level": analysis.level, "scenes": scenes,
    });

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../hifishifter-dsp-wasm/tests/fixtures/models-reference.json");
    if std::env::var("HFS_UPDATE_DSP_WASM_REFERENCE").as_deref() == Ok("1") {
        std::fs::write(path, format!("{actual}\n")).unwrap();
        return;
    }
    let pinned: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let differs = |of: &dyn Fn(&Value) -> Vec<f64>| largest_difference(&of(&actual), &of(&pinned));
    assert!(differs(&|v| numbers(&v["midi"])) < 1e-3);
    assert!(differs(&|v| numbers(&v["level"])) < 1e-6);
    for i in 0..scenes.len() {
        assert_eq!(
            actual["scenes"][i]["outputLen"],
            pinned["scenes"][i]["outputLen"]
        );
        let error = differs(&|v| numbers(&v["scenes"][i]["samples"]));
        assert!(error < 1e-3, "scene {i}: {error}");
    }
}
