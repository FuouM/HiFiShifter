//! NSF-HiFiGAN config.json and model path resolution.

use crate::ort::model_resolve;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
pub(super) struct NsfHifiganConfig {
    pub(super) sampling_rate: u32,
    pub(super) num_mels: usize,
    pub(super) hop_size: usize,
    pub(super) n_fft: usize,
    pub(super) win_size: usize,
    pub(super) fmin: f32,
    pub(super) fmax: f32,
}

/// On macOS the CoreML-compatible model variant (static Pad pads) is used
/// because the stock model's dynamic Pad input cannot be compiled by the
/// CoreML EP ("output_features has no value for 'Sub_output_0'").  The
/// variant is numerically identical to the stock model, so Intel macOS
/// (CPU-only) can use it too, and macOS bundles only this single model.
fn vocoder_model_filename() -> &'static str {
    if cfg!(target_os = "macos") {
        "pc_nsf_hifigan_coreml.onnx"
    } else {
        "pc_nsf_hifigan.onnx"
    }
}

/// A default model directory is usable when it holds a model variant and `config.json`.
fn default_dir_has_model(dir: &Path) -> bool {
    let has_model =
        dir.join(vocoder_model_filename()).is_file() || dir.join("pc_nsf_hifigan.onnx").is_file();
    has_model && dir.join("config.json").is_file()
}

pub(super) fn resolve_model_paths() -> Result<(PathBuf, PathBuf), String> {
    // Returns (onnx_path, config_path)
    if let Some(onnx) = crate::env_config::nsf_hifigan_onnx() {
        let dir = onnx.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let cfg = crate::env_config::nsf_hifigan_config()
            .or_else(|| {
                let p = dir.join("config.json");
                if p.is_file() {
                    Some(p)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| dir.join("config.json"));
        return Ok((onnx, cfg));
    }

    if let Some(dir) = model_resolve::resolve_model_dir(
        crate::nsf_hifigan_model_dir(),
        crate::env_config::nsf_hifigan_model_dir,
        "nsf_hifigan",
        default_dir_has_model,
    ) {
        let preferred = dir.join(vocoder_model_filename());
        let onnx = if preferred.is_file() {
            preferred
        } else {
            dir.join("pc_nsf_hifigan.onnx")
        };
        let cfg = dir.join("config.json");
        if onnx.is_file() && cfg.is_file() {
            return Ok((onnx, cfg));
        }
    }

    Err(
        "NSF-HiFiGAN ONNX model not found. Set HIFISHIFTER_NSF_HIFIGAN_ONNX (or HIFISHIFTER_NSF_HIFIGAN_MODEL_DIR)."
            .to_string(),
    )
}

pub(super) fn read_config(path: &Path) -> Result<NsfHifiganConfig, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read config.json failed: {e}"))?;
    let cfg = serde_json::from_slice::<NsfHifiganConfig>(&bytes)
        .map_err(|e| format!("parse config.json failed: {e}"))?;
    // Reject an odd difference here: the pad split of `mel_from_audio_fast` (left = d/2, right =
    // (d+1)/2) and the frame count of `mel_frame_count` only agree when `win_size - hop_size` is
    // even (2048/512 today). Fail at config load rather than with a one-frame mel/f0 mismatch at
    // runtime. Only the base config is constrained; per-keyShift ShiftPlan windows vary with
    // factor.
    if !(cfg.win_size.saturating_sub(cfg.hop_size)).is_multiple_of(2) {
        return Err(format!(
            "parse config.json failed: (win_size - hop_size) must be even, got {} - {}",
            cfg.win_size, cfg.hop_size
        ));
    }
    Ok(cfg)
}
