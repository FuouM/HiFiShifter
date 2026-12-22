//! Local data directory guard: the CLAP shell and the kernel must compute the same user data root.
//!
//! Design notes: docs/backend/hifishifter-plugin/tests/local_data_paths_agree.md

use std::path::PathBuf;

fn kernel_root() -> PathBuf {
    hifishifter_kernel::config_location::local_data_subdir("webview")
}

fn shell_root() -> PathBuf {
    hifishifter_plugin_core::local_data::local_data_subdir("webview")
}

#[test]
fn the_plugin_core_and_the_kernel_agree_on_the_local_data_root() {
    assert_eq!(
        shell_root(),
        kernel_root(),
        "the CLAP shell and the kernel resolve the local data root differently"
    );
}

#[test]
fn the_local_data_root_is_absolute_and_per_user() {
    let root = shell_root();
    assert!(root.is_absolute(), "{}", root.display());
    // Must not fall under the program directory (the CLAP profile could not open a window).
    assert!(
        !root.to_string_lossy().contains("Program Files"),
        "{} must not point into the install tree",
        root.display()
    );
}
