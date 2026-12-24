//! Native reference of the wasm decoder. The TS test (`dspModule.parity.test.ts`) decodes the
//! same files in the module, through its folder in memory: one mix of each file at its own
//! rate, so the pinned numbers are the decoded samples.
//!
//! Regenerate with `HFS_UPDATE_DSP_WASM_REFERENCE=1 cargo test -p hifishifter-dsp-wasm --test
//! decode`.

use hifishifter_kernel::audio_utils::decode_audio_f32_interleaved;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Relative to `backend/`.
const FILES: [&str; 9] = [
    "hifishifter-kernel/tests/fixtures/ts-port/channel/mono8.wav",
    "hifishifter-kernel/tests/fixtures/ts-port/channel/mono16.wav",
    "hifishifter-kernel/tests/fixtures/ts-port/channel/true16.wav",
    "hifishifter-kernel/tests/fixtures/ts-port/channel/ext24.wav",
    "hifishifter-kernel/tests/fixtures/ts-port/channel/fake32.wav",
    "hifishifter-kernel/tests/fixtures/ts-port/channel/truef32.wav",
    "hifishifter-kernel/tests/fixtures/ts-port/channel/list16.wav",
    "hifishifter-dsp-wasm/tests/fixtures/tone.flac",
    "hifishifter-dsp-wasm/tests/fixtures/tone.mp3",
];
/// At most this many samples of a file are pinned.
const KEPT: usize = 64;

fn reference() -> Value {
    let backend = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    FILES
        .iter()
        .map(|file| {
            let (rate, channels, samples) =
                decode_audio_f32_interleaved(&backend.join(file)).unwrap();
            let frames = samples.len() / usize::from(channels);
            let step = (frames / KEPT).max(1);
            // Decoded MP3 goes through cosines, the rest is exact.
            let tolerance = if file.ends_with(".mp3") { 1e-5 } else { 0.0 };
            json!({
                "file": file, "sampleRate": rate, "channels": channels, "frames": frames,
                "step": step, "tolerance": tolerance,
                "left": samples.iter().step_by(step * usize::from(channels)).collect::<Vec<_>>(),
            })
        })
        .collect()
}

#[test]
fn native_decoding_matches_the_pinned_fixture() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/decode-reference.json");
    let actual = format!("{}\n", serde_json::to_string_pretty(&reference()).unwrap());
    if std::env::var("HFS_UPDATE_DSP_WASM_REFERENCE").as_deref() == Ok("1") {
        std::fs::write(path, &actual).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(path).expect(
        "missing tests/fixtures/decode-reference.json; regenerate with \
         HFS_UPDATE_DSP_WASM_REFERENCE=1",
    );
    assert_eq!(on_disk.replace("\r\n", "\n"), actual);
}
