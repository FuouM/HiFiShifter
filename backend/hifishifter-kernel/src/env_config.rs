//! Typed accessors for every `HIFISHIFTER_*` environment variable the kernel reads.
//!
//! Design notes: docs/backend/hifishifter-kernel/env_config.md
//!
//! The variable-name strings live only in this file (`scripts/checks/check-kernel-env-reads.py`).
//! Accessors read the process environment on every call and return the parsed value or `None`
//! when the variable is unset or does not parse; defaults, clamping and read-once caching stay
//! with the caller, which owns the meaning of "unset".

use std::path::PathBuf;
use std::str::FromStr;

// -- helpers --

/// Trimmed value parsed as `T`; `None` when unset, non-UTF-8 or unparsable.
fn parsed<T: FromStr>(name: &str) -> Option<T> {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<T>().ok())
}

/// Trimmed, lower-cased value; `None` when unset or empty after trimming.
fn lowercase_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|raw| raw.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
}

/// Path from a UTF-8 value, trimmed and stripped of surrounding `"`; `None` when empty.
fn path_unquoted(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .map(|raw| raw.trim().trim_matches('"').to_string())
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from)
}

/// Like [`path_unquoted`] but accepts a non-UTF-8 value (lossy conversion).
fn path_unquoted_lossy(name: &str) -> Option<PathBuf> {
    let raw = std::env::var_os(name)?;
    let raw = raw.to_string_lossy().trim().trim_matches('"').to_owned();
    if raw.is_empty() {
        None
    } else {
        Some(PathBuf::from(raw))
    }
}

/// Path from a lossy value, trimmed but not unquoted; `None` when empty.
fn path_trimmed(name: &str) -> Option<PathBuf> {
    let raw = std::env::var_os(name)?;
    let raw = raw.to_string_lossy().trim().to_owned();
    if raw.is_empty() {
        None
    } else {
        Some(PathBuf::from(raw))
    }
}

/// Raw OS value, used verbatim as a path; `None` when unset or empty.
fn path_raw_non_empty(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

// -- directories and model locations --

/// Variable name: overrides the config directory (tests use their own dir).
pub const CONFIG_DIR_ENV: &str = "HIFISHIFTER_CONFIG_DIR";
/// Variable name: overrides the log directory (same meaning in both hosts).
pub const LOG_DIR_ENV: &str = "HIFISHIFTER_LOG_DIR";
/// Variable name: overrides the shared model directory (CI, troubleshooting, custom layouts).
pub const MODELS_DIR_ENV: &str = "HIFISHIFTER_MODELS_DIR";
/// Variable name: forces the DirectML adapter index (Windows).
pub const DML_DEVICE_ID_ENV: &str = "HIFISHIFTER_DML_DEVICE_ID";
/// Variable name: FCPE ONNX file.
pub const FCPE_ONNX_ENV: &str = "HIFISHIFTER_FCPE_ONNX";
/// Variable name: FCPE model directory.
pub const FCPE_MODEL_DIR_ENV: &str = "HIFISHIFTER_FCPE_MODEL_DIR";
/// Variable name: pins the global ONNX Runtime execution provider.
pub const ORT_EP_ENV: &str = "HIFISHIFTER_ORT_EP";
/// Variable name: new-style log verbosity (`off|low|...`, see `log_policy`).
pub const VERBOSITY_ENV: &str = "HIFISHIFTER_LOG_VERBOSITY";
/// Variable name: legacy log level (`off|error|warn|info|debug|trace`).
pub const LEGACY_LOG_ENV: &str = "HIFISHIFTER_LOG";
/// Variable name: HNSEP model file.
pub const HNSEP_ONNX_ENV: &str = "HIFISHIFTER_HNSEP_ONNX";
/// Variable name: HNSEP model directory.
pub const HNSEP_MODEL_DIR_ENV: &str = "HIFISHIFTER_HNSEP_MODEL_DIR";

/// `HIFISHIFTER_CONFIG_DIR`: config directory override; trimmed, empty = unset.
pub fn config_dir() -> Option<PathBuf> {
    path_trimmed(CONFIG_DIR_ENV)
}

/// `HIFISHIFTER_LOG_DIR`: log directory override; trimmed, empty = unset.
pub fn log_dir() -> Option<PathBuf> {
    path_trimmed(LOG_DIR_ENV)
}

/// `HIFISHIFTER_MODELS_DIR`: explicit shared model directory; trimmed, empty = unset.
pub fn models_dir() -> Option<PathBuf> {
    path_trimmed(MODELS_DIR_ENV)
}

/// `HIFISHIFTER_PLUGIN_CACHE_DIR`: root of the plugin PCM content cache (tests point it at a
/// scratch dir); used verbatim, empty = unset.
pub fn plugin_cache_dir() -> Option<PathBuf> {
    path_raw_non_empty("HIFISHIFTER_PLUGIN_CACHE_DIR")
}

/// `HIFISHIFTER_SOUNDTOUCH_DLL`: explicit SoundTouch runtime library path, tried first; used
/// verbatim (an empty value is passed on as an empty path).
pub fn soundtouch_dll() -> Option<PathBuf> {
    std::env::var_os("HIFISHIFTER_SOUNDTOUCH_DLL").map(PathBuf::from)
}

// -- logging --

/// `HIFISHIFTER_LOG_VERBOSITY`: raw value (not trimmed); `None` when unset or blank.
pub fn log_verbosity() -> Option<String> {
    non_blank_raw(VERBOSITY_ENV)
}

/// `HIFISHIFTER_LOG`: legacy log level, raw value (not trimmed); `None` when unset or blank.
pub fn legacy_log() -> Option<String> {
    non_blank_raw(LEGACY_LOG_ENV)
}

fn non_blank_raw(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

// -- ONNX Runtime sessions --

/// `HIFISHIFTER_ORT_EP`: raw value, not trimmed or lower-cased (`nsf_hifigan_onnx::ep_choice`
/// reports it as is, so an empty value stays empty there).
pub fn ort_ep_raw() -> Option<String> {
    std::env::var(ORT_EP_ENV).ok()
}

/// `HIFISHIFTER_ORT_EP`: global execution-provider choice (`cpu|auto|gpu|directml|...`),
/// trimmed and lower-cased; `None` when unset or empty.
pub fn ort_ep() -> Option<String> {
    lowercase_non_empty(ORT_EP_ENV)
}

/// `HIFISHIFTER_HIFIGAN_ORT_EP`: per-model EP for the vocoder; trimmed, lower-cased, empty = unset.
pub fn hifigan_ort_ep() -> Option<String> {
    lowercase_non_empty("HIFISHIFTER_HIFIGAN_ORT_EP")
}

/// `HIFISHIFTER_FCPE_ORT_EP`: per-model EP for the pitch detector; trimmed, lower-cased.
pub fn fcpe_ort_ep() -> Option<String> {
    lowercase_non_empty("HIFISHIFTER_FCPE_ORT_EP")
}

/// `HIFISHIFTER_HNSEP_ORT_EP`: per-model EP for the separator; trimmed, lower-cased.
pub fn hnsep_ort_ep() -> Option<String> {
    lowercase_non_empty("HIFISHIFTER_HNSEP_ORT_EP")
}

/// `HIFISHIFTER_GAME_ORT_EP`: per-model EP for GAME; trimmed, lower-cased.
pub fn game_ort_ep() -> Option<String> {
    lowercase_non_empty("HIFISHIFTER_GAME_ORT_EP")
}

/// `HIFISHIFTER_DML_DEVICE_ID`: DirectML adapter index (`i32`); `None` when unset or unparsable.
#[cfg(target_os = "windows")]
pub fn dml_device_id() -> Option<i32> {
    parsed(DML_DEVICE_ID_ENV)
}

/// `HIFISHIFTER_HNSEP_ORT_PROFILE_PREFIX`: when set, enables ORT operator profiling for the
/// separator session and uses this value as the profile file prefix.
pub fn hnsep_ort_profile_prefix() -> Option<PathBuf> {
    std::env::var_os("HIFISHIFTER_HNSEP_ORT_PROFILE_PREFIX").map(PathBuf::from)
}

// -- FCPE (pitch detector) --

/// `HIFISHIFTER_FCPE_ONNX`: FCPE model file; trimmed, unquoted, empty = unset.
pub fn fcpe_onnx() -> Option<PathBuf> {
    path_unquoted(FCPE_ONNX_ENV)
}

/// `HIFISHIFTER_FCPE_MODEL_DIR`: directory containing `fcpe.onnx`; trimmed, unquoted.
pub fn fcpe_model_dir() -> Option<PathBuf> {
    path_unquoted(FCPE_MODEL_DIR_ENV)
}

/// `HIFISHIFTER_FCPE_SAMPLE_RATE`: model input rate in Hz; `> 0`, caller default 16000.
pub fn fcpe_sample_rate() -> Option<u32> {
    parsed::<u32>("HIFISHIFTER_FCPE_SAMPLE_RATE").filter(|&v| v > 0)
}

/// `HIFISHIFTER_FCPE_HOP`: mel hop in samples; `> 0`, caller default 160.
pub fn fcpe_hop() -> Option<usize> {
    parsed::<usize>("HIFISHIFTER_FCPE_HOP").filter(|&v| v > 0)
}

/// `HIFISHIFTER_FCPE_N_FFT`: FFT size in samples; `> 0`, caller default 1024.
pub fn fcpe_n_fft() -> Option<usize> {
    parsed::<usize>("HIFISHIFTER_FCPE_N_FFT").filter(|&v| v > 0)
}

/// `HIFISHIFTER_FCPE_WIN_SIZE`: STFT window in samples; `> 0`, caller default 1024.
pub fn fcpe_win_size() -> Option<usize> {
    parsed::<usize>("HIFISHIFTER_FCPE_WIN_SIZE").filter(|&v| v > 0)
}

/// `HIFISHIFTER_FCPE_FMIN`: lowest mel frequency in Hz; finite and `>= 0`, caller default 0.
pub fn fcpe_fmin() -> Option<f32> {
    parsed::<f32>("HIFISHIFTER_FCPE_FMIN").filter(|v| v.is_finite() && *v >= 0.0)
}

/// `HIFISHIFTER_FCPE_FMAX`: highest mel frequency in Hz; finite and `> 0`, caller default
/// `sample_rate / 2`.
pub fn fcpe_fmax() -> Option<f32> {
    parsed::<f32>("HIFISHIFTER_FCPE_FMAX").filter(|v| v.is_finite() && *v > 0.0)
}

/// `HIFISHIFTER_FCPE_F0_GAP_MS`: short-gap fill for the FCPE f0 curve in ms; parsed WITHOUT
/// trimming; the caller clamps to `0..=200`, default 0 (off).
pub fn fcpe_f0_gap_ms() -> Option<f64> {
    std::env::var("HIFISHIFTER_FCPE_F0_GAP_MS")
        .ok()
        .and_then(|raw| raw.parse::<f64>().ok())
}

// -- HNSEP (harmonic/noise separator) --

/// `HIFISHIFTER_HNSEP_ONNX`: HNSEP model file; trimmed, unquoted, empty = unset.
pub fn hnsep_onnx() -> Option<PathBuf> {
    path_unquoted(HNSEP_ONNX_ENV)
}

/// `HIFISHIFTER_HNSEP_MODEL_DIR`: directory containing `hnsep.onnx`; trimmed, unquoted.
pub fn hnsep_model_dir() -> Option<PathBuf> {
    path_unquoted(HNSEP_MODEL_DIR_ENV)
}

/// `HIFISHIFTER_HNSEP_CACHE_CAPACITY`: separation cache entries; `> 0`, caller default 128.
pub fn hnsep_cache_capacity() -> Option<usize> {
    parsed::<usize>("HIFISHIFTER_HNSEP_CACHE_CAPACITY").filter(|v| *v > 0)
}

// -- GAME --

/// `HIFISHIFTER_GAME_MODEL_DIR`: GAME model directory; trimmed, unquoted, non-UTF-8 accepted.
pub fn game_model_dir() -> Option<PathBuf> {
    path_unquoted_lossy("HIFISHIFTER_GAME_MODEL_DIR")
}

// -- NSF-HiFiGAN vocoder --

/// `HIFISHIFTER_NSF_HIFIGAN_ONNX`: vocoder model file; trimmed, unquoted, empty = unset.
pub fn nsf_hifigan_onnx() -> Option<PathBuf> {
    path_unquoted("HIFISHIFTER_NSF_HIFIGAN_ONNX")
}

/// `HIFISHIFTER_NSF_HIFIGAN_CONFIG`: vocoder `config.json`; trimmed, unquoted.
pub fn nsf_hifigan_config() -> Option<PathBuf> {
    path_unquoted("HIFISHIFTER_NSF_HIFIGAN_CONFIG")
}

/// `HIFISHIFTER_NSF_HIFIGAN_MODEL_DIR`: vocoder model directory; trimmed, unquoted.
pub fn nsf_hifigan_model_dir() -> Option<PathBuf> {
    path_unquoted("HIFISHIFTER_NSF_HIFIGAN_MODEL_DIR")
}

/// `HIFISHIFTER_NSF_HIFIGAN_SEGMENT_FRAMES`: mel frames per segment on the mel-stretch path;
/// `> 0`, caller default 0 (no segmenting; segmenting needs `>= 16`).
pub fn nsf_hifigan_segment_frames() -> Option<usize> {
    parsed::<usize>("HIFISHIFTER_NSF_HIFIGAN_SEGMENT_FRAMES").filter(|v| *v > 0)
}

/// `HIFISHIFTER_NSF_HIFIGAN_OVERLAP_FRAMES`: segment overlap in mel frames on the mel-stretch
/// path; `> 0` (0 counts as unset), caller default is the main-path overlap.
pub fn nsf_hifigan_overlap_frames() -> Option<usize> {
    parsed::<usize>("HIFISHIFTER_NSF_HIFIGAN_OVERLAP_FRAMES").filter(|v| *v > 0)
}

/// `HIFISHIFTER_ONNX_CHUNK_SEC`: mel-stretch chunk length in seconds; finite and `> 0`,
/// caller default 10.
pub fn onnx_chunk_sec() -> Option<f64> {
    parsed::<f64>("HIFISHIFTER_ONNX_CHUNK_SEC").filter(|v| v.is_finite() && *v > 0.0)
}

/// `HIFISHIFTER_ONNX_OVERLAP_SEC`: mel-stretch chunk overlap in seconds; finite and `>= 0`,
/// caller default 0.1.
pub fn onnx_overlap_sec() -> Option<f64> {
    parsed::<f64>("HIFISHIFTER_ONNX_OVERLAP_SEC").filter(|v| v.is_finite() && *v >= 0.0)
}

/// `HIFISHIFTER_ONNX_CHUNK_FRAMES`: max mel frames per chunk (main path); `> 0`, caller
/// default 512.
pub fn onnx_chunk_frames() -> Option<usize> {
    parsed::<usize>("HIFISHIFTER_ONNX_CHUNK_FRAMES").filter(|v| *v > 0)
}

/// `HIFISHIFTER_ONNX_OVERLAP_FRAMES`: chunk overlap in mel frames (main path); `0` is valid
/// (hard concatenation), caller default 32.
pub fn onnx_overlap_frames() -> Option<usize> {
    parsed::<usize>("HIFISHIFTER_ONNX_OVERLAP_FRAMES")
}

// -- WORLD vocoder --

/// `HIFISHIFTER_WORLD_F0`: f0 estimator, trimmed and lower-cased (`dio|harvest`; anything else
/// means DIO); `None` when unset. An empty value is returned as `Some("")`.
pub fn world_f0() -> Option<String> {
    std::env::var("HIFISHIFTER_WORLD_F0")
        .ok()
        .map(|raw| raw.trim().to_ascii_lowercase())
}

/// `HIFISHIFTER_WORLD_F0_GAP_MS`: short-hole bound in ms, any parsed number (`<= 0` disables);
/// caller default 15.
pub fn world_f0_gap_ms() -> Option<f64> {
    parsed::<f64>("HIFISHIFTER_WORLD_F0_GAP_MS")
}

/// `HIFISHIFTER_WORLD_CHUNK_SEC`: analysis chunk in seconds, caller default and `>= 0.1` clamp.
pub fn world_chunk_sec() -> Option<f64> {
    parsed::<f64>("HIFISHIFTER_WORLD_CHUNK_SEC")
}

/// `HIFISHIFTER_WORLD_OVERLAP_SEC`: chunk overlap in seconds, caller default and `>= 0` clamp.
pub fn world_overlap_sec() -> Option<f64> {
    parsed::<f64>("HIFISHIFTER_WORLD_OVERLAP_SEC")
}

// -- pitch analysis, editing and take-pitch bridge --

/// `HIFISHIFTER_PITCH_CHUNK_SEC`: streaming analysis chunk in seconds; finite and `> 0`,
/// caller default 30. See [`pitch_chunking_enabled`] for `0`.
pub fn pitch_chunk_sec() -> Option<f64> {
    parsed::<f64>("HIFISHIFTER_PITCH_CHUNK_SEC").filter(|v| v.is_finite() && *v > 0.0)
}

/// `HIFISHIFTER_PITCH_CHUNK_SEC` as an on/off switch: `false` only when the value parses to a
/// number `<= 0` (or NaN); unset or unparsable keeps chunking on.
pub fn pitch_chunking_enabled() -> bool {
    std::env::var("HIFISHIFTER_PITCH_CHUNK_SEC")
        .ok()
        .as_deref()
        .map(|raw| raw.trim().parse::<f64>().map(|v| v > 0.0).unwrap_or(true))
        .unwrap_or(true)
}

/// `HIFISHIFTER_PITCH_CHUNK_CTX_SEC`: context around each chunk in seconds; finite and `> 0`,
/// caller default 0.3.
pub fn pitch_chunk_ctx_sec() -> Option<f64> {
    parsed::<f64>("HIFISHIFTER_PITCH_CHUNK_CTX_SEC").filter(|v| v.is_finite() && *v > 0.0)
}

/// `HIFISHIFTER_PITCH_EDIT_ALGO`: pitch-edit algorithm name, trimmed and lower-cased; `None`
/// when unset or empty.
pub fn pitch_edit_algo() -> Option<String> {
    lowercase_non_empty("HIFISHIFTER_PITCH_EDIT_ALGO")
}

/// The four `HIFISHIFTER_TAKE_PITCH_*` A/B overrides of the take-envelope unvoiced policy.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TakePitchEnv {
    /// `HIFISHIFTER_TAKE_PITCH_UNVOICED`: fill mode name, raw value.
    pub unvoiced: Option<String>,
    /// `HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS`: max bridged gap in ms; finite.
    pub max_bridge_ms: Option<f64>,
    /// `HIFISHIFTER_TAKE_PITCH_RAMP_FRAMES`: ramp length in frames; finite (the caller also
    /// requires `>= 0`).
    pub ramp_frames: Option<f64>,
    /// `HIFISHIFTER_TAKE_PITCH_SILENCE_PEAK`: silence peak level; finite.
    pub silence_peak: Option<f64>,
}

impl TakePitchEnv {
    /// Reads the overrides from the process environment.
    pub fn from_process_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the overrides from an injectable value source (testable).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let number = |name: &str| -> Option<f64> {
            lookup(name)
                .and_then(|raw| raw.trim().parse::<f64>().ok())
                .filter(|value| value.is_finite())
        };
        Self {
            unvoiced: lookup("HIFISHIFTER_TAKE_PITCH_UNVOICED"),
            max_bridge_ms: number("HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS"),
            ramp_frames: number("HIFISHIFTER_TAKE_PITCH_RAMP_FRAMES"),
            silence_peak: number("HIFISHIFTER_TAKE_PITCH_SILENCE_PEAK"),
        }
    }
}

/// `HIFISHIFTER_STRETCH_SILENCE_RMS`: hard-silence RMS threshold after time stretch; the
/// caller clamps to `>= 0`, default is its built-in constant.
pub fn stretch_silence_rms() -> Option<f32> {
    parsed::<f32>("HIFISHIFTER_STRETCH_SILENCE_RMS")
}

// -- caches and export --

/// `HIFISHIFTER_PCM_CACHE_BUDGET_MB`: PCM cache budget in MiB; `> 0`.
pub fn pcm_cache_budget_mb() -> Option<u64> {
    parsed::<u64>("HIFISHIFTER_PCM_CACHE_BUDGET_MB").filter(|v| *v > 0)
}

/// `HIFISHIFTER_PITCH_CACHE_BUDGET_MB`: clip pitch cache budget in MiB; `> 0`, default is
/// 1/16 of the PCM budget.
pub fn pitch_cache_budget_mb() -> Option<u64> {
    parsed::<u64>("HIFISHIFTER_PITCH_CACHE_BUDGET_MB").filter(|v| *v > 0)
}

/// `HIFISHIFTER_CLIP_PITCH_CACHE_MAX_ENTRIES`: clip pitch cache entry limit; `0` means
/// unlimited (the caller maps it), caller default 4096.
pub fn clip_pitch_cache_max_entries() -> Option<usize> {
    parsed::<usize>("HIFISHIFTER_CLIP_PITCH_CACHE_MAX_ENTRIES")
}

/// `HIFISHIFTER_RENDERED_CLIP_CACHE_CAPACITY`: whole-clip render cache entries; `> 0`, caller
/// default 1024.
pub fn rendered_clip_cache_capacity() -> Option<usize> {
    parsed::<usize>("HIFISHIFTER_RENDERED_CLIP_CACHE_CAPACITY").filter(|v| *v > 0)
}

/// `HIFISHIFTER_EXPORT_RENDER_CACHE`: `Some(false)` for `0|false|off|no` (case-insensitive,
/// trimmed), `Some(true)` for any other value, `None` when unset (follow the cache setting).
pub fn export_render_cache() -> Option<bool> {
    std::env::var("HIFISHIFTER_EXPORT_RENDER_CACHE")
        .ok()
        .map(|value| {
            !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_pitch_env_ignores_non_finite_numbers() {
        let env = TakePitchEnv::from_lookup(|name| match name {
            "HIFISHIFTER_TAKE_PITCH_SILENCE_PEAK" => Some("NaN".to_string()),
            "HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS" => Some(" 120 ".to_string()),
            _ => None,
        });
        assert_eq!(env.silence_peak, None);
        assert_eq!(env.max_bridge_ms, Some(120.0));
        assert_eq!(env.unvoiced, None);
    }
}
