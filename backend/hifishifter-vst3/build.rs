//! Build script of the VST3 shell: injects the product version (single source:
//! `src-tauri/tauri.conf.json`) as `HFS_PRODUCT_VERSION` and declares runtime search paths for
//! ELF / Mach-O (cargo drops link args of rlibs). Build identity comes from the kernel via
//! `hifishifter_kernel::build_info`.

use hifishifter_build_support::{link_runtime_search_paths, product_version};

fn main() {
    product_version::emit(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        env!("CARGO_PKG_VERSION"),
    );
    link_runtime_search_paths();
}
