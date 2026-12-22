//! Shared ORT session builder with consistent optimization policy (whole-clip HNSEP dynamic CPU
//! workspaces do not retain a huge arena; model/DSP and chunking semantics are unchanged).
//!
//! Design notes: docs/backend/hifishifter-kernel/vocoder_ort_session.md
//!
//! All three ONNX models (NSF-HiFiGAN, FCPE, HNSEP) should use the same
//! optimization stack. GPU acceleration is provided by:
//!   - CoreML EP (Metal / Neural Engine) — macOS ARM64, primary GPU path
//!   - WebGPU EP (Dawn backend)          — Linux x86_64 (Vulkan), macOS (Metal)
//!   - DirectML EP (DX12)                — Windows only
//!
//! On platforms without GPU prebuilt binaries, sessions gracefully fall
//! back to CPU. This module centralizes EP registration so individual
//! vocoder modules don't drift.
//!
//! # Shape policy
//!
//! Sessions keep the models' dynamic axes (`batch`, `time`) **unpinned**.
//! An earlier revision pinned the vocoder's `time` axis to a constant so the
//! CoreML EP could compile the graph, but that made CoreML ~1.7x *slower*
//! than CPU (measured: 10.2 s vs 6.2 s for 47.6 s of audio) and forced every
//! chunk — however short — to be padded up to that constant.  On ONNX Runtime
//! 1.28 the CoreML EP compiles the dynamic graph without help and runs it
//! ~7.7x faster than CPU with bit-comparable output.  See
//! `docs/hifigan-gpu-acceleration.md` for the full measurement table.

mod build_lease;
mod dml;
mod ep_registry;
mod session_build;
pub(crate) mod smoke_test;

pub use build_lease::{
    acquire_session_build_lock, begin_diagnostic_run, prewarm_verdict, DiagnosticRun,
    SessionBuildError, SessionBuildLease,
};
pub use dml::{dml_device_index_for_key, effective_dml_device_id};
pub use ep_registry::{
    async_session_prewarm_enabled, cpu_only_mode, disable_coreml, disable_webgpu,
    ep_settings_generation, set_async_session_prewarm, set_runtime_dml_device_id,
    set_runtime_ep_override,
};
pub(crate) use ep_registry::{disable_directml, enable_directml};
pub use session_build::{
    build_diagnostic_session, build_ort_session, build_ort_session_with_ep,
    diagnose_available_providers, diagnose_gpu, set_host_thread_budget, DiagnosticBudget,
    DiagnosticSession, GpuDiagnostic,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrtSessionRole {
    /// NSF-HiFiGAN vocoder — full GPU budget, aggressive optimizations.
    Vocoder,
    /// FCPE pitch analysis — smaller model, share GPU with vocoder.
    PitchDetector,
    /// HNSEP harmonic+noise separation — medium model, share GPU with vocoder.
    Separator,
    /// GAME note segmenter — five linked ONNX graphs.
    Game,
}

#[cfg(test)]
mod tests;
