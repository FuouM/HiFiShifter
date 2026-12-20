//! Build-script helpers shared by the workspace crates (a `[build-dependencies]` crate).
//!
//! It depends on nothing but std, so every build script can use it: a build script compiles
//! before its own crate, and this crate never needs the kernel or any other member.
//!
//! - [`git_info`]: bakes the commit / dirty flag / GitHub link into the crate that reads them
//!   (`hifishifter_kernel::build_info`);
//! - [`product_version`]: injects `HFS_PRODUCT_VERSION` from `src-tauri/tauri.conf.json`;
//! - [`link_runtime_search_paths`]: the `$ORIGIN` / `@loader_path` search path of a cdylib.

mod build_git;
pub mod git_info;
pub mod product_version;

/// 让本 cdylib 只依赖**同 bundle 内**的共享库，不依赖编译环境的任何绝对路径。
///
/// 【为什么必须由产出 cdylib 的 crate 调用】cargo 对非 cdylib/bin 目标的
/// `cargo:rustc-link-arg` 是**丢弃**的：kernel 是 rlib，写在它的 build script 里
/// 产物的 `readelf -d` 里一个 RPATH 都没有，`ldd` 直接报 `libwebgpu_dawn.so`、
/// `libSoundTouchDLL.so` "not found"。
///
/// 【为什么是 `$ORIGIN` 而不是改 `LD_LIBRARY_PATH`】插件跑在宿主进程里，那是用户的
/// 环境；能改的只有自己的 ELF 动态段。macOS 对应的是 `@loader_path`（Mach-O 没有
/// 进程级搜索路径可言）。
pub fn link_runtime_search_paths() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    match target_os.as_str() {
        // 同目录：`Contents/x86_64-linux/` 里同时放模块与它的两个 .so。
        "linux" | "freebsd" | "android" => {
            println!("cargo:rustc-link-arg=-Wl,--enable-new-dtags");
            println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
        }
        // `Contents/MacOS/HiFiShifter` + `Contents/Frameworks/*.dylib`。
        "macos" => {
            println!("cargo:rustc-link-arg=-Wl,-rpath,@loader_path/../Frameworks");
        }
        _ => {}
    }
}
