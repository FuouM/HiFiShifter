//! Silence detection settings.

use crate::config::defaults::default_true_value;

/// UI settings (persisted to app_config.json).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SilenceDetectSettings {
    #[serde(default = "default_silence_method")]
    pub method: String,
    #[serde(default = "default_silence_threshold")]
    pub threshold_db: f64,
    #[serde(default)]
    pub adaptive: bool,
    #[serde(default = "default_silence_min_silence")]
    pub min_silence_ms: f64,
    #[serde(default)]
    pub min_sound_ms: f64,
    #[serde(default = "default_silence_padding")]
    pub padding_ms: f64,
    #[serde(default = "default_silence_cut_fade")]
    pub cut_fade_ms: f64,
    #[serde(default = "default_silence_action")]
    pub action: String,
    #[serde(default = "default_true_value")]
    pub delete_silent_clips: bool,
    #[serde(default)]
    pub sync_all_takes: bool,
}

impl Default for SilenceDetectSettings {
    fn default() -> Self {
        Self {
            method: default_silence_method(),
            threshold_db: default_silence_threshold(),
            adaptive: false,
            min_silence_ms: default_silence_min_silence(),
            min_sound_ms: 0.0,
            padding_ms: default_silence_padding(),
            cut_fade_ms: default_silence_cut_fade(),
            action: default_silence_action(),
            delete_silent_clips: true,
            sync_all_takes: false,
        }
    }
}

fn default_silence_method() -> String {
    "rms".to_string()
}
fn default_silence_threshold() -> f64 {
    -50.0
}
fn default_silence_min_silence() -> f64 {
    120.0
}
fn default_silence_padding() -> f64 {
    10.0
}
fn default_silence_cut_fade() -> f64 {
    5.0
}
fn default_silence_action() -> String {
    "close".to_string()
}
