//! Build script of the CLAP shell: single-source product version (shared with App / VST3) and
//! the runtime search path of the cdylib. The build identity (commit / dirty flag) is injected
//! by the kernel and read through `hifishifter_kernel::build_info`.

use hifishifter_build_support::{link_runtime_search_paths, product_version};

fn main() {
    product_version::emit(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        env!("CARGO_PKG_VERSION"),
    );
    link_runtime_search_paths();
}
