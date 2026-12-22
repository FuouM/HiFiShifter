//! Build-time git info (baked in by build.rs via rustc-env); readers live in the kernel.
//!
//! Design notes: docs/backend/src-tauri/build_info.md

pub(crate) use hifishifter_kernel::build_info::{commit_full, commit_short, dirty, repo_url};

/// Product version (single source: `src-tauri/tauri.conf.json`, not `CARGO_PKG_VERSION`).
pub(crate) fn version() -> &'static str {
    env!("HFS_PRODUCT_VERSION")
}

/// User-visible version string:
/// `0.1.0-beta.14` / `0.1.0-beta.14 (34d4ac89)` / `0.1.0-beta.14 (34d4ac89 dirty)`.
pub(crate) fn display_version() -> String {
    hifishifter_kernel::build_info::display_version(version())
}
