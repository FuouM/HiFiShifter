//! Where the model file and its config.json are.

use super::config::{parse_config, NsfHifiganConfig};
use crate::ort::model_resolve;
use std::path::{Path, PathBuf};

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
    parse_config(&bytes)
}
