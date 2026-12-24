//! Native reference of the wasm export: the start of the `arrange` scene written in each output
//! format. The TS test (`dspModule.parity.test.ts`) exports the same in the module and decodes
//! the file it gets.
//!
//! Regenerate with `HFS_UPDATE_DSP_WASM_REFERENCE=1 cargo test -p hifishifter-dsp-wasm --test
//! export`.

use hifishifter_dsp_wasm::{export, MixdownRequest, SourceStore};
use hifishifter_kernel::audio_utils::decode_audio_f32_interleaved;
use hifishifter_kernel::encode::OutputSpec;
use hifishifter_kernel::mixdown::ProgressCallback;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const SAMPLE_STEP: usize = 97;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn mix_reference() -> Value {
    let text = std::fs::read_to_string(fixture("mixdown-reference.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// The sources of the mixdown reference (`sample` in `tests/mixdown.rs`).
fn store(reference: &Value) -> SourceStore {
    let mut store = SourceStore::default();
    for source in reference["sources"].as_array().unwrap() {
        let number = |key: &str| source[key].as_u64().unwrap() as u32;
        let (rate, channels) = (number("sampleRate"), number("channels"));
        let amplitude = source["amplitude"].as_f64().unwrap() as f32;
        let samples = (0..number("frames"))
            .flat_map(|i| (0..channels as usize).map(move |c| (i, c)))
            .map(|(i, c)| {
                let freq = source["freqsHz"][c].as_f64().unwrap() as f32;
                (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * amplitude
            })
            .collect();
        let id = source["id"].as_str().unwrap();
        store.set(id, rate, channels, samples).unwrap();
    }
    store
}

/// `arrange` up to its stretched clip, whose samples differ in wasm.
fn request(reference: &Value) -> Value {
    let mut request = reference["scenes"]["arrange"]["request"].clone();
    request["endSec"] = json!(0.9);
    request
}

fn run(request: &Value, output: &Value, path: &Path) -> Result<Vec<f64>, String> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let progress = ProgressCallback::new({
        let seen = Arc::clone(&seen);
        move |value| seen.lock().unwrap().push(value)
    });
    let output: OutputSpec = serde_json::from_value(output.clone()).unwrap();
    let request = MixdownRequest::from_json(&request.to_string())?;
    export(request, output, path, &store(&mix_reference()), progress)?;
    let seen = seen.lock().unwrap().clone();
    Ok(seen)
}

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("hfs-dsp-export-{}-{name}", std::process::id()))
}

fn reference() -> Value {
    let request = request(&mix_reference());
    // (output, bytes that may differ, sample tolerance)
    let outputs = [
        (json!({}), 0, 1e-6),
        (
            json!({"channelMode": "mono", "wav": {"bitDepth": "i16"}}),
            0,
            5e-5,
        ),
        (
            json!({"dither": "tpdf", "wav": {"bitDepth": "i24"}}),
            0,
            2e-6,
        ),
        (
            json!({"format": "flac", "flac": {"bitDepth": "i16", "compressionLevel": 3}}),
            64,
            5e-5,
        ),
        (
            json!({"format": "mp3", "mp3": {"mode": {"mode": "cbr", "bitrateKbps": 96},
                   "tags": {"title": "Tön", "artist": " ", "album": null, "comment": "x"}}}),
            0,
            2e-3,
        ),
    ];
    outputs
        .into_iter()
        .enumerate()
        .map(|(i, (output, byte_tolerance, tolerance))| {
            let ext = output["format"].as_str().unwrap_or("wav").to_string();
            let path = temp(&format!("{i}.{ext}"));
            run(&request, &output, &path).unwrap();
            let bytes = std::fs::metadata(&path).unwrap().len();
            let (rate, channels, samples) = decode_audio_f32_interleaved(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            let channels = usize::from(channels);
            json!({
                "output": output, "extension": ext, "bytes": bytes,
                "byteTolerance": byte_tolerance, "sampleRate": rate, "channels": channels,
                "frames": samples.len() / channels, "tolerance": tolerance,
                "step": SAMPLE_STEP,
                "left": samples.iter().step_by(SAMPLE_STEP * channels).collect::<Vec<_>>(),
            })
        })
        .collect()
}

#[test]
fn native_exports_match_the_pinned_fixture() {
    let path = fixture("export-reference.json");
    let actual = format!("{}\n", serde_json::to_string_pretty(&reference()).unwrap());
    if std::env::var("HFS_UPDATE_DSP_WASM_REFERENCE").as_deref() == Ok("1") {
        std::fs::write(path, &actual).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(path).expect(
        "missing tests/fixtures/export-reference.json; regenerate with \
         HFS_UPDATE_DSP_WASM_REFERENCE=1",
    );
    assert_eq!(on_disk.replace("\r\n", "\n"), actual);
}

#[test]
fn progress_rises_to_one() {
    let path = temp("progress.wav");
    let seen = run(&request(&mix_reference()), &json!({}), &path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    assert_eq!(seen.first(), Some(&0.0));
    assert_eq!(seen.last(), Some(&1.0));
}

#[test]
fn a_pitch_edit_without_an_analysed_source_is_not_exported() {
    let mut request = mix_reference()["scenes"]["pitch"]["request"].clone();
    request["timeline"]["params_by_root_track"]["a"]["pitch_orig"] = json!([]);
    let path = temp("unpitched.wav");
    let error = run(&request, &json!({}), &path).unwrap_err();
    assert!(error.contains("not analysed"), "{error}");
    assert!(!path.exists());
}
