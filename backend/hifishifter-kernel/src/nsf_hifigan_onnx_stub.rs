//! HiFiGAN without ONNX Runtime. The model is unavailable unless the host of the process runs it
//! ([`crate::host_inference`], for the wasm module); mel analysis and chunking are then the code
//! of the real build.
//!
//! Signatures must match the real implementation exactly: `lib.rs` swaps this file in via
//! `#[path]` when the `onnx` feature is off, and callers have one closure type annotation. Change
//! both together, or the no-ONNX build goes red first (lesson of 35e9f1fc).

#[path = "nsf_hifigan_onnx/chunking.rs"]
mod chunking;
#[path = "nsf_hifigan_onnx/config.rs"]
mod config;
#[path = "nsf_hifigan_onnx/dsp.rs"]
mod dsp;
#[path = "nsf_hifigan_onnx/mel.rs"]
mod mel;
#[path = "nsf_hifigan_onnx/mel_stretch.rs"]
mod mel_stretch;
#[path = "nsf_hifigan_onnx/model.rs"]
mod model;
#[path = "nsf_hifigan_onnx/host_runtime.rs"]
mod runtime;

/// What `prewarm.rs` and `session.rs` give the shared files in the real build.
mod prewarm {
    pub(super) use super::is_available;
}
mod session {
    pub(super) use crate::host_inference::EPOCH as SESSION_EPOCH;
}

pub use chunking::{env_chunk_sec, env_overlap_sec, infer_pitch_edit_chunked_optimized};
pub use mel_stretch::infer_pitch_edit_chunked_mel_stretch;

pub fn probe_load() {
    // ONNX feature disabled.
}

pub fn is_available() -> bool {
    crate::host_inference::model(crate::host_inference::HIFIGAN).is_some()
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

/// Which model the host runs, and how its input is cut.
pub fn cache_identity() -> Result<String, String> {
    let model = crate::host_inference::model(crate::host_inference::HIFIGAN)
        .ok_or("onnx feature disabled")?;
    let mut hash = blake3::Hasher::new();
    for part in [&model.identity, &model.config] {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.update(&crate::synth_clip_cache::RENDER_PIPELINE_VERSION.to_le_bytes());
    hash.update(&chunking::chunk_max_frames().to_le_bytes());
    hash.update(&chunking::chunk_overlap_frames().to_le_bytes());
    Ok(hash.finalize().to_hex().to_string())
}
/// Without ONNX there is no model file to digest; same name as the real implementation.
pub fn model_digest_cached() -> Option<&'static str> {
    None
}
/// No neural inference without the compiled model.
pub fn inference_runs() -> u64 {
    0
}
