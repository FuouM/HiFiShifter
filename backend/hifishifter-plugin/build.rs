//! 插件实现层的构建脚本。
//!
//! 两件事：把产品版本的**单一来源**（`src-tauri/tauri.conf.json`）注入为
//! `HFS_PRODUCT_VERSION`；给本 crate 自己的测试二进制声明 `$ORIGIN` 运行时搜索路径
//! （它们与外壳 cdylib 一样要找到同目录的 .so）。构建身份（commit / 脏标志）由内核
//! 注入，本 crate 经 `hifishifter_kernel::build_info` 读取。

use hifishifter_build_support::{link_runtime_search_paths, product_version};

fn main() {
    product_version::emit(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        env!("CARGO_PKG_VERSION"),
    );
    link_runtime_search_paths();
}
