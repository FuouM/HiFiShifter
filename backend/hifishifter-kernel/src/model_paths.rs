//! Locations of the ONNX model files (process-wide, write-once).
//!
//! The host registers paths at startup and the kernel reads them on use, so the kernel knows
//! neither Tauri's `path()` nor any directory layout at compile time.
//!
//! Design notes: docs/backend/hifishifter-kernel/model_paths.md

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static NSF_HIFIGAN_MODEL_DIR: OnceLock<PathBuf> = OnceLock::new();
static HNSEP_MODEL_DIR: OnceLock<PathBuf> = OnceLock::new();
static FCPE_ONNX_PATH: OnceLock<PathBuf> = OnceLock::new();
static GAME_MODEL_DIR: OnceLock<PathBuf> = OnceLock::new();

/// NSF-HiFiGAN model directory (contains `pc_nsf_hifigan.onnx` and `config.json`).
pub fn nsf_hifigan_model_dir() -> Option<&'static Path> {
    NSF_HIFIGAN_MODEL_DIR.get().map(|p| p.as_path())
}

/// hnsep (breath separation) model directory.
pub fn hnsep_model_dir() -> Option<&'static Path> {
    HNSEP_MODEL_DIR.get().map(|p| p.as_path())
}

/// FCPE pitch detection model file path.
pub fn fcpe_onnx_path() -> Option<&'static Path> {
    FCPE_ONNX_PATH.get().map(|p| p.as_path())
}

/// GAME note segmentation model directory.
pub fn game_model_dir() -> Option<&'static Path> {
    GAME_MODEL_DIR.get().map(|p| p.as_path())
}

/// Registers the NSF-HiFiGAN model directory; `false` = already registered (not overwritten).
pub fn set_nsf_hifigan_model_dir(path: PathBuf) -> bool {
    NSF_HIFIGAN_MODEL_DIR.set(path).is_ok()
}

/// Registers the hnsep model directory; `false` = already registered (not overwritten).
pub fn set_hnsep_model_dir(path: PathBuf) -> bool {
    HNSEP_MODEL_DIR.set(path).is_ok()
}

/// Registers the FCPE model path; `false` = already registered (not overwritten).
pub fn set_fcpe_onnx_path(path: PathBuf) -> bool {
    FCPE_ONNX_PATH.set(path).is_ok()
}

/// Registers the GAME model directory; `false` = already registered (not overwritten).
pub fn set_game_model_dir(path: PathBuf) -> bool {
    GAME_MODEL_DIR.set(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A registered path must be readable back.
    #[test]
    fn a_registered_path_reads_back() {
        // The registries are process-wide singletons and tests run in parallel: write-once
        // semantics keep them from clobbering each other (first registrant wins, later gets false).
        let p = PathBuf::from("C:/models/fcpe/fcpe.onnx");
        let first = set_fcpe_onnx_path(p.clone());
        assert_eq!(fcpe_onnx_path(), Some(p.as_path()));
        // A second registration must fail without overwriting.
        let second = set_fcpe_onnx_path(PathBuf::from("C:/other.onnx"));
        assert_ne!(first, second);
        assert_eq!(fcpe_onnx_path(), Some(p.as_path()));
    }
}
