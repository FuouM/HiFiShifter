//! Model file lookup shared by the ONNX modules: dev-tree, packaged and executable-relative
//! locations.
//!
//! Design notes: docs/backend/hifishifter-kernel/ort.md

use std::path::{Path, PathBuf};

/// Dev-tree locations of `resources/models/<subdir>`, in search order: the kernel crate's own
/// `resources/`, then the app crate's `resources/` (what packaging ships; without looking there
/// the kernel's own tests would fail on "model not in the kernel dir").
pub(crate) fn dev_tree_model_dirs(subdir: &str) -> impl Iterator<Item = PathBuf> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let own = manifest.join("resources").join("models").join(subdir);
    let app = manifest.parent().map(|p| {
        p.join("src-tauri")
            .join("resources")
            .join("models")
            .join(subdir)
    });
    std::iter::once(own).chain(app)
}

/// Release / portable layout: `models/<subdir>` next to the executable (`CARGO_MANIFEST_DIR`
/// points at the build machine in release builds and does not exist there).
pub(crate) fn exe_model_dir(subdir: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join("models").join(subdir))
}

/// First default model directory (dev tree, then next to the executable) that `accepts` it.
pub(crate) fn default_model_dir_guess(
    subdir: &str,
    accepts: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    dev_tree_model_dirs(subdir)
        .chain(exe_model_dir(subdir))
        .find(|dir| accepts(dir))
}

/// Model directory by priority: the one registered by the host, the environment variable, then the
/// default guess. The first hit wins; the caller still checks that the model file exists in it.
pub(crate) fn resolve_model_dir(
    registered: Option<&Path>,
    env_dir: impl FnOnce() -> Option<PathBuf>,
    subdir: &str,
    accepts: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    registered
        .map(Path::to_path_buf)
        .or_else(env_dir)
        .or_else(|| default_model_dir_guess(subdir, accepts))
}
