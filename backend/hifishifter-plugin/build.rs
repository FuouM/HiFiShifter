//! Build script for the plugin implementation layer.
//!
//! Injects the product version (single source: `src-tauri/tauri.conf.json`) as
//! `HFS_PRODUCT_VERSION` and declares the `$ORIGIN` runtime search path for this crate's own
//! test binaries (they need the sibling .so, like the shell cdylib). Build identity (commit,
//! dirty flag) is injected by the kernel and read via `hifishifter_kernel::build_info`.

use hifishifter_build_support::{link_runtime_search_paths, product_version};

fn main() {
    product_version::emit(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        env!("CARGO_PKG_VERSION"),
    );
    link_runtime_search_paths();
}
