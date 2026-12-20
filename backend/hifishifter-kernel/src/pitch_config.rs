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
    /// Setting `HIFISHIFTER_PITCH_CHUNK_SEC=0` disables chunking and falls back to one-shot
    /// whole-file analysis: an escape valve for memory problems on very long material, and a
    /// way to compare against differences introduced by chunking.
    pub chunking_enabled: bool,
}

impl PitchAnalysisConfig {
    pub fn global() -> &'static Self {
        static CFG: OnceLock<PitchAnalysisConfig> = OnceLock::new();
        CFG.get_or_init(|| {
            // `env_f64` filters out 0, so "disabled" needs its own check of the raw string.
            let chunk_env = std::env::var("HIFISHIFTER_PITCH_CHUNK_SEC").ok();
            let chunking_enabled = chunk_env
                .as_deref()
                .map(|raw| raw.trim().parse::<f64>().map(|v| v > 0.0).unwrap_or(true))
                .unwrap_or(true);
            PitchAnalysisConfig {
                chunk_sec: env_f64("HIFISHIFTER_PITCH_CHUNK_SEC").unwrap_or(30.0),
                chunk_ctx_sec: env_f64("HIFISHIFTER_PITCH_CHUNK_CTX_SEC").unwrap_or(0.3),
                chunking_enabled,
            }
        })
    }
}

fn env_f64(name: &str) -> Option<f64> {
    std::env::var(name)
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
}
