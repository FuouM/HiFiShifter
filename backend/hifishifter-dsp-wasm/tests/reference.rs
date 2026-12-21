//! Native reference outputs for the wasm smoke test (`scripts/wasm/smoke-dsp-wasm.mjs`).
//!
//! The wasm module must produce the same numbers as the native kernel. WORLD's f0 is
//! bit-identical across the two builds (pure C++ without SIMD); Signalsmith's FFT takes
//! different float paths, so the stretch is compared by length and RMS within a tolerance.
//!
//! Regenerate after an intended DSP change with
//! `HFS_UPDATE_DSP_WASM_REFERENCE=1 cargo test -p hifishifter-dsp-wasm --test reference`.

use serde_json::{json, Value};
use std::path::PathBuf;

const SAMPLE_RATE: u32 = 16_000;
const FREQ_HZ: f32 = 220.0;
const AMPLITUDE: f32 = 0.5;
const FRAME_PERIOD_MS: f64 = 5.0;
const STRETCH_RATIO: f64 = 1.5;

/// One second of a sine; the smoke script builds the same input with `Math.fround`.
fn sine() -> Vec<f32> {
    (0..SAMPLE_RATE as usize)
        .map(|i| {
            (2.0 * std::f32::consts::PI * FREQ_HZ * i as f32 / SAMPLE_RATE as f32).sin() * AMPLITUDE
        })
        .collect()
}

fn rms(values: &[f32]) -> f64 {
    let sum: f64 = values.iter().map(|v| f64::from(*v) * f64::from(*v)).sum();
    (sum / values.len().max(1) as f64).sqrt()
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dsp-reference.json")
}

fn reference() -> Value {
    let input = sine();
    let f0 = hifishifter_dsp_wasm::world_f0(&input, SAMPLE_RATE, FRAME_PERIOD_MS);
    let stretched =
        hifishifter_dsp_wasm::stretch_offline(&input, 1, SAMPLE_RATE, STRETCH_RATIO).unwrap();
    json!({
        "input": {
            "kind": "sine",
            "sampleRate": SAMPLE_RATE,
            "freqHz": FREQ_HZ,
            "amplitude": AMPLITUDE,
            "frames": input.len(),
        },
        "worldF0": {
            "framePeriodMs": FRAME_PERIOD_MS,
            "f0": f0,
        },
        "stretch": {
            "timeRatio": STRETCH_RATIO,
            "outputLen": stretched.len(),
            "rms": rms(&stretched),
            "rmsTolerance": 1e-3,
        },
    })
}

#[test]
fn native_reference_matches_the_pinned_fixture() {
    let actual = format!("{}\n", serde_json::to_string_pretty(&reference()).unwrap());
    if std::env::var("HFS_UPDATE_DSP_WASM_REFERENCE").as_deref() == Ok("1") {
        std::fs::write(fixture_path(), &actual).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(fixture_path()).expect(
        "missing tests/fixtures/dsp-reference.json; regenerate with \
         HFS_UPDATE_DSP_WASM_REFERENCE=1",
    );
    assert_eq!(on_disk.replace("\r\n", "\n"), actual);
}

#[test]
fn the_reference_input_is_voiced_at_its_frequency() {
    let f0 = hifishifter_dsp_wasm::world_f0(&sine(), SAMPLE_RATE, FRAME_PERIOD_MS);
    let voiced: Vec<f32> = f0.into_iter().filter(|v| *v > 0.0).collect();
    let mean = voiced.iter().sum::<f32>() / voiced.len() as f32;
    assert!(voiced.len() > 150, "only {} voiced frames", voiced.len());
    assert!((mean - FREQ_HZ).abs() < 2.0, "mean f0 {mean}");
}
