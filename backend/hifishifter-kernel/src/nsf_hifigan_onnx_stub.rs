//! HiFiGAN interface without ONNX: no fake model, inference or cache identity.
//!
//! Signatures must match the real implementation exactly: `lib.rs` swaps this file in via
//! `#[path]` when the `onnx` feature is off, and callers have one closure type annotation. Change
//! both together, or the no-ONNX build goes red first (lesson of 35e9f1fc).

use std::sync::Arc;

pub fn probe_load() {
    // ONNX feature disabled.
}

pub fn is_available() -> bool {
    false
}

// Stub for ONNX diagnostic info
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnnxDiagnosticInfo {
    pub compiled: bool,
    pub available: bool,
    pub error: Option<String>,
    pub ep_choice: String,
    pub active_ep: String,
    pub onnx_version: Option<String>,
    pub providers: Option<Vec<String>>,
    /// Always None in stub (ONNX not compiled). Real type: GpuDiagnostic.
    pub gpu_diagnostic: Option<serde_json::Value>,
}

pub fn diagnose_onnx_availability() -> OnnxDiagnosticInfo {
    OnnxDiagnosticInfo {
        compiled: false,
        available: false,
        error: Some("ONNX feature not compiled".to_string()),
        ep_choice: "disabled".to_string(),
        active_ep: "none".to_string(),
        onnx_version: None,
        providers: None,
        gpu_diagnostic: None,
    }
}

pub fn compiled() -> bool {
    false
}

pub fn model_load_error() -> Option<String> {
    Some("ONNX feature not compiled".to_string())
}

pub fn ep_choice() -> String {
    "disabled".to_string()
}

/// Same name as the onnx variant; no callers in a no-onnx build, kept for interface consistency.
pub fn active_ep() -> String {
    "none".to_string()
}

/// Same name as the onnx variant; no session without onnx, so an empty string (the UI shows no
/// device).
pub fn active_backend_name() -> &'static str {
    ""
}

pub fn update_ort_ep(_choice: &str, _device_id: Option<i32>) {}

pub fn drop_shared_session() {}

pub fn ensure_background_prewarm() {}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkResults {
    pub cpu_median_ms: f64,
    pub cpu_rt_factor: f64,
    pub gpu_median_ms: Option<f64>,
    pub gpu_rt_factor: Option<f64>,
    pub dml_median_ms: Option<f64>,
    pub dml_rt_factor: Option<f64>,
    pub dml_error: Option<String>,
    pub benchmark_samples: usize,
    pub gpu_available: bool,
    pub dml_available: bool,
    pub gpu_device_id: i32,
    pub available_providers: Vec<String>,
    pub ort_build_info: String,
    pub gpu_devices: Vec<serde_json::Value>,
}

pub fn run_benchmark() -> Result<BenchmarkResults, String> {
    Err("ONNX feature not compiled".to_string())
}

/// Benchmark smoke run used by the mobile diagnostics summary; mirrors the
/// ONNX build's interface so the app compiles with `--no-default-features`.
pub fn run_benchmark_smoke(_frames: usize, _runs: usize) -> Result<u128, String> {
    Err("ONNX feature not compiled".to_string())
}

// -- chunked-inference stubs (same interface as nsf_hifigan_onnx.rs) --
// NOTE: the callerless `infer_pitch_edit_chunked` was removed from the real implementation
// (replaced by infer_pitch_edit_chunked_optimized / _mel_stretch), so it is gone here too.
// NOTE: render progress reporting moved to the feature-independent `renderer::progress`.

pub fn env_chunk_sec() -> f64 {
    10.0
}

pub fn env_overlap_sec() -> f64 {
    0.1
}

/// Mel-stretch variant used when caller performs time-stretch in mel-domain
/// before invoking the vocoder. Stubbed to match real interface when ONNX
/// feature is disabled so `cargo check` / builds that compile without the
/// `onnx` feature still succeed.
pub fn infer_pitch_edit_chunked_mel_stretch(
    mono: &[f32],
    _sample_rate: u32,
    _playback_rate: f64,
    _start_sec: f64,
    _midi_at_time: impl Fn(f64) -> f64 + Clone,
    _formant_shift_fn: impl Fn(f64) -> f32 + Clone,
    _chunk_sec: f64,
    _overlap_sec: f64,
) -> Result<Vec<f32>, String> {
    // ONNX feature disabled: bypass. We ignore playback_rate and formant
    // adjustments in the stub and return input PCM unchanged.
    Ok(mono.to_vec())
}

pub fn infer_pitch_edit_chunked_optimized(
    mono_pcm: &[f32],
    _sample_rate: u32,
    _start_sec: f64,
    _midi_at_time: impl Fn(f64) -> f64 + Clone,
    _formant_shift_at_time: impl Fn(f64) -> f32 + Clone,
    _chunk_cache_get: &dyn Fn(usize, usize, f64, f64) -> Option<Arc<Vec<f32>>>,
    _chunk_cache_put: &dyn Fn(usize, usize, f64, f64, Arc<Vec<f32>>),
) -> Result<Vec<f32>, String> {
    Ok(mono_pcm.to_vec())
}
/// Without ONNX no model cache identity is provided.
pub fn cache_identity() -> Result<String, String> {
    Err("onnx feature disabled".into())
}
/// Without ONNX there is no model file to digest; same name as the real implementation.
pub fn model_digest_cached() -> Option<&'static str> {
    None
}
/// No neural inference without the compiled model.
pub fn inference_runs() -> u64 {
    0
}
