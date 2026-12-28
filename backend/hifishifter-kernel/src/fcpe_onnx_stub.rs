//! FCPE without ONNX Runtime (used when the `onnx` feature is disabled): unavailable unless the
//! host of the process runs the model ([`crate::host_inference`], for the wasm module).

use crate::fcpe_dsp::{
    build_mel_from_waveform, decode_model_output_to_f0_hz, fit_f0_to_frames, target_frame_count,
    FCPE_MELS,
};
use crate::host_inference::{self, Input, FCPE};

pub use crate::fcpe_dsp::{FCPE_F0_MAX_HZ, FCPE_F0_MIN_HZ};

pub fn is_available() -> bool {
    host_inference::model(FCPE).is_some()
}

/// As the real build; unvoiced frames stand in until the host has the result.
pub fn infer_f0_hz_f32(
    mono: &[f32],
    sample_rate: u32,
    frame_period_ms: f64,
    f0_floor: f64,
    f0_ceil: f64,
) -> Result<Vec<f64>, String> {
    if mono.is_empty() {
        return Ok(Vec::new());
    }
    let target_frames = target_frame_count(mono.len(), sample_rate, frame_period_ms);
    let (mel, frames) = build_mel_from_waveform(mono, sample_rate, FCPE_MELS, true)?;
    let mel = Input::new("mel", vec![1, frames, FCPE_MELS], mel);
    let Some(output) = host_inference::run(FCPE, vec![mel])? else {
        return Ok(vec![0.0; target_frames]);
    };
    let f0 = decode_model_output_to_f0_hz(&output.dims, &output.data);
    Ok(fit_f0_to_frames(&f0, target_frames, f0_floor, f0_ceil))
}

pub fn drop_shared_session() {}

/// Stub pool scope: the stub never builds sessions, so this is a no-op.
pub struct FcpeSessionPoolScope;

pub fn scope_session_pool(_limit: usize) -> FcpeSessionPoolScope {
    FcpeSessionPoolScope
}

pub fn update_ort_ep(_choice: &str, _device_id: Option<i32>) {}

pub fn ensure_background_prewarm() {}
