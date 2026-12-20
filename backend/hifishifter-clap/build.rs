//! CLAP 外壳的构建脚本：产品版本单一来源（与 App / VST3 共用）与 cdylib 的运行时搜索路径。
//! 构建身份（commit / 脏标志）由内核注入，外壳经 `hifishifter_kernel::build_info` 读取。

use hifishifter_build_support::{link_runtime_search_paths, product_version};

fn main() {
    product_version::emit(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        env!("CARGO_PKG_VERSION"),
    );
    link_runtime_search_paths();
}
