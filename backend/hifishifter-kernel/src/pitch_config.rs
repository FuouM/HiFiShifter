//! Global configuration of chunked streaming pitch analysis.
//!
//! Only the fields that are actually wired are kept: chunk length / context length / whether
//! chunking is enabled.

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy)]
pub struct PitchAnalysisConfig {
    pub chunk_sec: f64,
    pub chunk_ctx_sec: f64,
    /// Whether chunked streaming analysis is enabled.
    ///
    /// Setting the pitch chunk-seconds variable to `0` disables chunking and falls back to one-shot
    /// whole-file analysis: an escape valve for memory problems on very long material, and a
    /// way to compare against differences introduced by chunking.
    pub chunking_enabled: bool,
}

impl PitchAnalysisConfig {
    pub fn global() -> &'static Self {
        static CFG: OnceLock<PitchAnalysisConfig> = OnceLock::new();
        CFG.get_or_init(|| {
            // `pitch_chunk_sec` filters out 0, so "disabled" has its own accessor.
            PitchAnalysisConfig {
                chunk_sec: crate::env_config::pitch_chunk_sec().unwrap_or(30.0),
                chunk_ctx_sec: crate::env_config::pitch_chunk_ctx_sec().unwrap_or(0.3),
                chunking_enabled: crate::env_config::pitch_chunking_enabled(),
            }
        })
    }
}
