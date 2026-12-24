//! Native reference of the wasm mixdown. The TS test
//! (`frontend/src/tsBackend/dsp/dspModule.parity.test.ts`) sends the pinned
//! requests to the module and compares with the numbers here.
//!
//! Two scenes: `arrange` covers what the mixer itself does (gains, fades, a stretched clip, a
//! reversed loop, a muted track, a render window), `pitch` a WORLD pitch edit.
//!
//! Regenerate after an intended DSP change with
//! `HFS_UPDATE_DSP_WASM_REFERENCE=1 cargo test -p hifishifter-dsp-wasm --test mixdown`.

use hifishifter_dsp_wasm::{mixdown, MixdownRequest, SourceStore};
use serde_json::{json, Value};
use std::path::PathBuf;

const SOURCE_RATE: u32 = 16_000;
/// Every how many samples of a mix the fixture keeps one. Odd: both channels take turns.
const SAMPLE_STEP: usize = 97;

/// (id, channels, frequencies, amplitude, frames)
const SOURCES: [(&str, u32, [f32; 2], f32, usize); 2] = [
    ("mem://tone.wav", 1, [220.0, 0.0], 0.5, 16_000),
    ("mem://pair.wav", 2, [330.0, 440.0], 0.4, 8_000),
];

fn sample(freq: f32, amplitude: f32, i: usize) -> f32 {
    (2.0 * std::f32::consts::PI * freq * i as f32 / SOURCE_RATE as f32).sin() * amplitude
}

fn store() -> SourceStore {
    let mut store = SourceStore::default();
    for (id, channels, freqs, amplitude, frames) in SOURCES {
        let samples = (0..frames)
            .flat_map(|i| (0..channels as usize).map(move |c| sample(freqs[c], amplitude, i)))
            .collect();
        store.set(id, SOURCE_RATE, channels, samples).unwrap();
    }
    store
}

fn clip(id: &str, track: &str, source: &str, start: f64, length: f64, source_sec: f64) -> Value {
    json!({
        "id": id, "track_id": track, "name": id, "start_sec": start, "length_sec": length,
        "color": "#000000", "active_take_id": format!("{id}_t"),
        "takes": [{
            "id": format!("{id}_t"), "name": id, "source_path": source,
            "duration_sec": source_sec, "source_start_sec": 0.0, "source_end_sec": source_sec,
            "playback_rate": 1.0,
        }],
    })
}

fn track(id: &str, order: i32, algo: &str) -> Value {
    json!({"id": id, "name": id, "order": order, "muted": false, "solo": false, "volume": 1.0,
           "compose_enabled": false, "pitch_analysis_algo": algo, "color": "#000000"})
}

fn arrange() -> Value {
    let mut faded = clip("faded", "a", "mem://tone.wav", 0.1, 0.8, 1.0);
    faded["takes"][0]["gain"] = json!(0.5);
    faded["fade_in_sec"] = json!(0.1);
    faded["fade_out_sec"] = json!(0.2);
    let mut slow = clip("slow", "b", "mem://pair.wav", 0.9, 0.75, 0.5);
    slow["takes"][0]["playback_rate"] = json!(0.8);
    let mut looped = clip("looped", "b", "mem://pair.wav", 1.7, 0.7, 0.5);
    looped["takes"][0]["loop_enabled"] = json!(true);
    looped["takes"][0]["reversed"] = json!(true);
    let mut quiet = track("b", 1, "none");
    quiet["volume"] = json!(0.7);
    let mut silent = track("c", 2, "none");
    silent["muted"] = json!(true);
    json!({
        "sampleRate": 24_000, "startSec": 0.05, "endSec": 2.5,
        "timeline": {
            "bpm": 120.0, "project_sec": 3.0,
            "tracks": [track("a", 0, "none"), quiet, silent],
            "clips": [faded, slow, looped, clip("unheard", "c", "mem://tone.wav", 0.0, 1.0, 1.0)],
        },
    })
}

fn pitch(analysed: bool) -> Value {
    let frames = 201;
    let orig = if analysed { vec![57.0; frames] } else { vec![] };
    json!({
        "sampleRate": 16_000, "endSec": 1.0,
        "timeline": {
            "bpm": 120.0, "project_sec": 1.0,
            "tracks": [track("a", 0, "world_dll")],
            "clips": [clip("sung", "a", "mem://tone.wav", 0.0, 1.0, 1.0)],
            "params_by_root_track": {"a": {
                "frame_period_ms": 5.0, "pitch_orig": orig, "pitch_edit": vec![61.0; frames],
                "pitch_edit_user_modified": true,
            }},
        },
    })
}

fn mix(request: &Value) -> Result<(Vec<f32>, u32), String> {
    let request = MixdownRequest::from_json(&request.to_string())?;
    mixdown(request, &store()).map(|m| (m.samples, m.unpitched_clips))
}

fn rms(values: &[f32]) -> f64 {
    let sum: f64 = values.iter().map(|v| f64::from(*v) * f64::from(*v)).sum();
    (sum / values.len().max(1) as f64).sqrt()
}

/// `tolerance` is on single samples; the stretched clip of `arrange` is outside it (the
/// Signalsmith FFT takes other float paths in wasm), so `stretched` names its seconds.
fn scene(request: Value, tolerance: f64, stretched: Option<[f64; 2]>) -> Value {
    let (samples, unpitched) = mix(&request).unwrap();
    assert_eq!(unpitched, 0);
    json!({
        "request": request,
        "outputLen": samples.len(),
        "rms": rms(&samples),
        "rmsTolerance": 1e-3,
        "sampleTolerance": tolerance,
        "stretchedSec": stretched,
        "samples": samples.iter().step_by(SAMPLE_STEP).collect::<Vec<_>>(),
    })
}

fn reference() -> Value {
    json!({
        "sources": SOURCES.iter().map(|(id, channels, freqs, amplitude, frames)| json!({
            "id": id, "sampleRate": SOURCE_RATE, "channels": channels, "freqsHz": freqs,
            "amplitude": amplitude, "frames": frames,
        })).collect::<Vec<_>>(),
        "sampleStep": SAMPLE_STEP,
        "scenes": {
            "arrange": scene(arrange(), 1e-6, Some([0.9, 1.65])),
            "pitch": scene(pitch(true), 2e-4, None),
        },
    })
}

#[test]
fn native_mixes_match_the_pinned_fixture() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mixdown-reference.json");
    let actual = format!("{}\n", serde_json::to_string_pretty(&reference()).unwrap());
    if std::env::var("HFS_UPDATE_DSP_WASM_REFERENCE").as_deref() == Ok("1") {
        std::fs::write(path, &actual).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(path).expect(
        "missing tests/fixtures/mixdown-reference.json; regenerate with \
         HFS_UPDATE_DSP_WASM_REFERENCE=1",
    );
    assert_eq!(on_disk.replace("\r\n", "\n"), actual);
}

/// Mean f0 of the voiced frames of the left channel.
fn heard_hz(stereo: &[f32]) -> f32 {
    let left: Vec<f32> = stereo.iter().step_by(2).copied().collect();
    let f0 = hifishifter_dsp_wasm::world_f0(&left, 16_000, 5.0);
    let voiced: Vec<f32> = f0.into_iter().filter(|v| *v > 0.0).collect();
    voiced.iter().sum::<f32>() / voiced.len() as f32
}

#[test]
fn a_pitch_edit_sounds_only_with_an_analysed_source() {
    let (edited, unpitched) = mix(&pitch(true)).unwrap();
    assert_eq!(unpitched, 0);
    assert!((heard_hz(&edited) - 277.18).abs() < 2.0);

    let (dry, unpitched) = mix(&pitch(false)).unwrap();
    assert_eq!(unpitched, 1);
    assert!((heard_hz(&dry) - 220.0).abs() < 2.0);
}

#[test]
fn the_arrangement_is_heard_where_it_should_be() {
    let (samples, _) = mix(&arrange()).unwrap();
    let at = |from: f64, to: f64| {
        let frame = |t: f64| ((t - 0.05) * 24_000.0).round() as usize * 2;
        rms(&samples[frame(from)..frame(to)])
    };
    // Before the first clip and after the last one: nothing, so the muted track is not heard.
    assert_eq!(at(0.05, 0.1), 0.0);
    assert_eq!(at(2.4, 2.5), 0.0);
    // A sine of 0.5 at gain 0.5, past the fade in.
    let level = 0.25 / std::f64::consts::SQRT_2;
    assert!((at(0.3, 0.6) - level).abs() < 0.01, "{}", at(0.3, 0.6));
    // The loop goes past the end of its source (0.5 s) at 0.4 x the track volume.
    let level = 0.28 / std::f64::consts::SQRT_2;
    assert!((at(2.25, 2.35) - level).abs() < 0.01, "{}", at(2.25, 2.35));
}

#[test]
fn unusable_requests_are_errors() {
    let mut missing = pitch(true);
    missing["timeline"]["clips"][0]["takes"][0]["source_path"] = json!("mem://no.wav");
    assert!(mix(&missing).unwrap_err().contains("mem://no.wav"));

    let mut soundtouch = arrange();
    soundtouch["stretch"] = json!("soundtouch");
    assert!(mix(&soundtouch).unwrap_err().contains("SoundTouch"));

    let mut unknown = arrange();
    unknown["samplerate"] = json!(1);
    assert!(mix(&unknown).unwrap_err().contains("samplerate"));

    let mut store = SourceStore::default();
    assert!(store.set("x", 16_000, 3, vec![0.0; 3]).is_err());
    assert!(store.set("x", 16_000, 2, vec![0.0; 3]).is_err());
}
