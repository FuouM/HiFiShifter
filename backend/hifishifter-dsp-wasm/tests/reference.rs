//! Native reference outputs for the wasm smoke test (`scripts/wasm/smoke-dsp-wasm.mjs`).
//!
//! The wasm module must produce the same numbers as the native kernel. WORLD's f0 is
//! bit-identical across the two builds (pure C++ without SIMD); Signalsmith's FFT takes
//! different float paths, so the stretch is compared by length and RMS within a tolerance. The
//! WORLD shift goes through `exp` and `log` of two different math libraries, so its samples are
//! compared within a tolerance too (measured: 5.5e-5).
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
/// A3 (the sine) up to C#4. The last quarter of the curve has no pitch.
const SHIFT_SOURCE_MIDI: f32 = 57.0;
const SHIFT_TARGET_MIDI: f32 = 61.0;
/// Every how many samples of the shifted sine the fixture keeps one.
const SHIFT_SAMPLE_STEP: usize = 50;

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

fn shift_curves() -> (Vec<f32>, Vec<f32>) {
    let frames = (1000.0 / FRAME_PERIOD_MS) as usize + 1;
    let source = (0..frames)
        .map(|i| {
            if i * 4 < frames * 3 {
                SHIFT_SOURCE_MIDI
            } else {
                0.0
            }
        })
        .collect();
    (source, vec![SHIFT_TARGET_MIDI; frames])
}

fn shifted() -> Vec<f32> {
    let (source, target) = shift_curves();
    hifishifter_dsp_wasm::world_shift(&sine(), SAMPLE_RATE, FRAME_PERIOD_MS, &source, &target)
        .unwrap()
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dsp-reference.json")
}

fn reference() -> Value {
    let input = sine();
    let f0 = hifishifter_dsp_wasm::world_f0(&input, SAMPLE_RATE, FRAME_PERIOD_MS);
    let stretched =
        hifishifter_dsp_wasm::stretch_offline(&input, 1, SAMPLE_RATE, STRETCH_RATIO).unwrap();
    let shifted = shifted();
    let (source_midi, target_midi) = shift_curves();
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
        "worldShift": {
            "framePeriodMs": FRAME_PERIOD_MS,
            "sourceMidi": source_midi,
            "targetMidi": target_midi,
            "outputLen": shifted.len(),
            "sampleStep": SHIFT_SAMPLE_STEP,
            "sampleTolerance": 2e-4,
            "samples": shifted.iter().step_by(SHIFT_SAMPLE_STEP).collect::<Vec<_>>(),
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

#[test]
fn world_shift_reaches_the_target_and_returns_unpitched_audio_unchanged() {
    let input = sine();
    let out = shifted();
    assert_eq!(out.len(), input.len());

    let f0 = hifishifter_dsp_wasm::world_f0(&out[..SAMPLE_RATE as usize / 2], SAMPLE_RATE, 5.0);
    let voiced: Vec<f32> = f0.into_iter().filter(|v| *v > 0.0).collect();
    let mean = voiced.iter().sum::<f32>() / voiced.len() as f32;
    assert!((mean - 277.18).abs() < 2.0, "mean f0 {mean}");

    // Past the mix-back fade of the last pitched frame. The renderer removes the mean first.
    let tail = SAMPLE_RATE as usize * 9 / 10;
    for (a, b) in out[tail..].iter().zip(&input[tail..]) {
        assert!((a - b).abs() < 1e-3, "{a} != {b}");
    }
}

#[test]
fn world_shift_rejects_an_unusable_time_grid() {
    let shift =
        |rate, period| hifishifter_dsp_wasm::world_shift(&[0.0; 64], rate, period, &[], &[]);
    assert!(shift(0, 5.0).is_err());
    assert!(shift(16_000, 0.0).is_err());
    assert!(shift(16_000, f64::NAN).is_err());
    assert_eq!(shift(16_000, 5.0).unwrap(), vec![0.0; 64]);
}
