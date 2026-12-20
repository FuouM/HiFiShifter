//! VST3 外壳的构建脚本。
//!
//! 两件事：把产品版本的**单一来源**（`src-tauri/tauri.conf.json`）注入为
//! `HFS_PRODUCT_VERSION`；给 ELF / Mach-O 声明 `$ORIGIN` 运行时搜索路径（真正产出
//! cdylib 的是外壳 crate，cargo 对 rlib 的 `cargo:rustc-link-arg` 是丢弃的）。
//! 构建身份（commit / 脏标志）由内核注入，外壳经 `hifishifter_kernel::build_info` 读取。

use hifishifter_build_support::{link_runtime_search_paths, product_version};

fn main() {
    product_version::emit(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        env!("CARGO_PKG_VERSION"),
    );
    link_runtime_search_paths();
}
