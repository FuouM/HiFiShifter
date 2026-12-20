//! Build-script helpers shared by the workspace crates (a `[build-dependencies]` crate).
//!
//! Design notes: docs/backend/build-support/lib.md
//!
//! Modules: [`git_info`], [`product_version`], [`link_runtime_search_paths`].

mod build_git;
pub mod git_info;
pub mod product_version;

/// Makes the cdylib depend only on shared libraries inside its own bundle.
///
/// Must be called from the crate that produces the cdylib: cargo drops
/// `cargo:rustc-link-arg` for non-cdylib/bin targets.
pub fn link_runtime_search_paths() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    match target_os.as_str() {
        // The module and its two .so files share `Contents/x86_64-linux/`.
        "linux" | "freebsd" | "android" => {
            println!("cargo:rustc-link-arg=-Wl,--enable-new-dtags");
            println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
        }
        // `Contents/MacOS/` plus `Contents/Frameworks/`.
        "macos" => {
            println!("cargo:rustc-link-arg=-Wl,-rpath,@loader_path/../Frameworks");
        }
        _ => {}
    }
}
