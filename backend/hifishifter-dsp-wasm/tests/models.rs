//! Neural models that run in the host: the passes over a call, with stand-ins for the models.
//! The real models are compared in `hifishifter-kernel/tests/host_models_reference.rs`.
//!
//! One test: the kernel holds the host's models and results per process.

use hifishifter_dsp_wasm::{analyze, mixdown, MixdownRequest, SourceStore};
use hifishifter_kernel::host_inference::{self, HostModel, Output, Request, FCPE, HIFIGAN};
use serde_json::{json, Value};

const RATE: u32 = 44_100;
const ID: &str = "mem://tone.wav";
const CONFIG: &str = r#"{"sampling_rate":44100,"num_mels":128,"hop_size":512,"n_fft":2048,"win_size":2048,"fmin":40,"fmax":16000}"#;

fn sine(hz: impl Fn(usize) -> f32, len: usize) -> Vec<f32> {
    let mut phase = 0.0f32;
    (0..len)
        .map(|i| {
            phase = (phase + std::f32::consts::TAU * hz(i) / RATE as f32) % std::f32::consts::TAU;
            phase.sin() * 0.4
        })
        .collect()
}

/// The vocoder sings a sine at `f0`; the detector finds the same bin in every frame.
fn stand_in(request: &Request) -> Output {
    let [mel, rest @ ..] = &request.inputs[..] else {
        panic!("no inputs");
    };
    if request.model == FCPE {
        assert_eq!((mel.name, mel.dims[0], mel.dims[2]), ("mel", 1, 128));
        let frames = mel.dims[1];
        let mut latent = vec![0.0; frames * 360];
        for frame in latent.chunks_mut(360) {
            frame[200] = 0.9;
        }
        return Output {
            dims: vec![1, frames as i64, 360],
            data: latent,
        };
    }
    assert_eq!(request.model, HIFIGAN);
    let f0 = &rest[0];
    assert_eq!((mel.dims[1], f0.name, f0.dims[1]), (128, "f0", mel.dims[2]));
    let data = sine(|i| f0.data[i / 512], f0.data.len() * 512);
    Output {
        dims: vec![1, 1, data.len() as i64],
        data,
    }
}

/// Repeats `call` until it needs no more model runs, and counts them.
fn passes<T>(mut call: impl FnMut() -> T) -> (T, usize) {
    let mut runs = 0;
    loop {
        let result = call();
        let requests = host_inference::pending();
        if requests.is_empty() {
            host_inference::reset();
            return (result, runs);
        }
        runs += requests.len();
        assert!(runs < 100, "the passes don't end");
        host_inference::supply(requests.iter().map(|r| stand_in(r)).collect()).unwrap();
    }
}

fn request(target_midi: f32, rate: f64) -> MixdownRequest {
    let frames = 1700;
    let request: Value = json!({
        "sampleRate": RATE, "endSec": 8.0 / rate,
        "timeline": {
            "bpm": 120.0, "project_sec": 8.0 / rate,
            "tracks": [{"id": "a", "name": "a", "order": 0, "muted": false, "solo": false,
                "volume": 1.0, "compose_enabled": true, "color": "#000000",
                "pitch_analysis_algo": "nsf_hifigan_onnx"}],
            "clips": [{
                "id": "sung", "track_id": "a", "name": "sung", "start_sec": 0.0,
                "length_sec": 8.0 / rate, "color": "#000000", "active_take_id": "t",
                "takes": [{"id": "t", "name": "t", "source_path": ID, "duration_sec": 8.0,
                    "source_start_sec": 0.0, "source_end_sec": 8.0, "playback_rate": rate}],
            }],
            "params_by_root_track": {"a": {
                "frame_period_ms": 5.0, "pitch_orig": vec![57.0; frames],
                "pitch_edit": vec![target_midi; frames], "pitch_edit_user_modified": true,
            }},
        },
    });
    MixdownRequest::from_json(&request.to_string()).unwrap()
}

/// Mean f0 of the voiced frames of the left channel between 1 s and 7 s.
fn heard_hz(stereo: &[f32]) -> f32 {
    let left: Vec<f32> = stereo.iter().step_by(2).copied().collect();
    let f0 = hifishifter_dsp_wasm::world_f0(&left[44_100..7 * 44_100], RATE, 5.0);
    let voiced: Vec<f32> = f0.into_iter().filter(|v| *v > 0.0).collect();
    voiced.iter().sum::<f32>() / voiced.len() as f32
}

#[test]
fn the_host_runs_the_models_between_passes() {
    // Built together with a crate that turns on ONNX Runtime in the kernel.
    if !host_inference::IN_USE {
        return;
    }
    // No results of an earlier run, and none left for the app.
    let cache = concat!(env!("CARGO_TARGET_TMPDIR"), "/models-cache");
    let _ = std::fs::remove_dir_all(cache);
    std::env::set_var("HIFISHIFTER_PLUGIN_CACHE_DIR", cache);
    let mut store = SourceStore::default();
    store
        .set(ID, RATE, 1, sine(|_| 220.0, 8 * RATE as usize))
        .unwrap();
    let mix = |midi: f32, rate: f64| mixdown(request(midi, rate), &store);

    // Without the models: no pitch, no vocoder.
    let plain = analyze(&store, ID, 5.0).unwrap();
    assert_eq!((plain.level.len(), plain.midi.len()), (1600, 0));
    assert!(mix(61.0, 1.0).unwrap_err().contains("unavailable"));

    let model = |config: &str| HostModel {
        identity: "1".to_string(),
        config: config.to_string(),
    };
    assert!(host_inference::enable("hnsep", model("")).is_err());
    host_inference::enable(FCPE, model("")).unwrap();
    host_inference::enable(HIFIGAN, model(CONFIG)).unwrap();

    let (analysis, runs) = passes(|| analyze(&store, ID, 5.0).unwrap());
    assert_eq!(runs, 1);
    assert_eq!((analysis.level.len(), analysis.midi.len()), (1600, 1600));
    assert!(analysis.midi.iter().all(|m| *m == analysis.midi[0]) && analysis.midi[0] > 0.0);

    // Two chunks of at most 512 frames, both asked for in the first pass.
    let (edited, runs) = passes(|| mix(61.0, 1.0).unwrap());
    assert_eq!(runs, 2);
    assert!((heard_hz(&edited.samples) - 277.18).abs() < 2.0);

    // The placeholders of the first pass are in no cache, the finished chunks are.
    let (again, runs) = passes(|| mix(61.0, 1.0).unwrap());
    assert_eq!(runs, 0);
    assert_eq!(again.samples, edited.samples);

    let (other, runs) = passes(|| mix(64.0, 1.0).unwrap());
    assert_eq!(runs, 2);
    assert!((heard_hz(&other.samples) - 329.63).abs() < 2.0);

    // A stretched clip is stretched by the vocoder, in one run up to 10 s.
    let (slow, runs) = passes(|| mix(61.0, 0.8).unwrap());
    assert_eq!(runs, 1);
    assert_eq!(slow.samples.len(), 2 * 10 * RATE as usize);
    assert!((heard_hz(&slow.samples) - 277.18).abs() < 2.0);

    // Outputs that don't fit the requests are refused, and the requests stay open.
    mix(66.0, 1.0).unwrap();
    assert!(host_inference::supply(Vec::new()).is_err());
    let short = || Output {
        dims: vec![1, 1, 2],
        data: vec![0.0],
    };
    assert!(host_inference::supply(vec![short(), short()]).is_err());
    assert_eq!(host_inference::pending().len(), 2);
    let two = || Output {
        dims: vec![1, 1, 2],
        data: vec![0.0; 2],
    };
    host_inference::supply(vec![two(), two()]).unwrap();
    assert!(mix(66.0, 1.0).unwrap_err().contains("chunk output"));
}
