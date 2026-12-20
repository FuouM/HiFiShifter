//! Format feature boundary: `ara2-bridge` companion / format features are decided only by the
//! final cdylib.
//!
//! Design notes: docs/backend/hifishifter-plugin/tests/format_feature_boundary.md

use std::path::PathBuf;
use std::process::Command;

/// Output of `cargo tree -p <pkg> -e features` (offline; failure is an assertion failure).
fn feature_tree(package: &str) -> String {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../Cargo.toml");
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--manifest-path"])
        .arg(&manifest)
        .args(["--edges", "features", "--offline", "-p", package])
        .output()
        .expect("cargo tree must run");
    assert!(
        output.status.success(),
        "cargo tree -p {package} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        // Only ara2-bridge lines; same-named features of other crates are not this check's concern.
        .filter(|line| line.contains("ara2-bridge"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The shared layer must not enable any format feature: only `plugin` (semantic traits) and the
/// bare `companion` (binding layer), so no SDK requirement enters its dependency graph.
#[test]
fn the_implementation_layer_enables_no_format_feature() {
    let tree = feature_tree("hifishifter-plugin");
    for forbidden in [
        "feature \"vst3\"",
        "feature \"clap\"",
        "feature \"audio-unit-v2\"",
    ] {
        assert!(
            !tree.contains(forbidden),
            "hifishifter-plugin 的依赖图把 ara2-bridge 的格式特性 {forbidden} 拉了进来：\
             格式特性由最终 cdylib 决定（见各外壳的 Cargo.toml），共享层只要 plugin + companion"
        );
    }
}

/// The CLAP shell enables only the `clap` format feature (pure Rust): a CLAP build needs no
/// VST3/ARA SDK.
#[test]
fn the_clap_shell_enables_only_the_clap_feature() {
    let tree = feature_tree("hifishifter-clap");
    assert!(
        tree.contains("feature \"clap\"") || tree.contains("companion feature \"clap\""),
        "hifishifter-clap 的依赖图没有启用 ara2-bridge/clap：ARA-over-CLAP 的入口类型来自它"
    );
    for forbidden in ["feature \"vst3\"", "feature \"audio-unit-v2\""] {
        assert!(
            !tree.contains(forbidden),
            "hifishifter-clap 的依赖图把 {forbidden} 拉了进来：\
             CLAP 外壳不得携带其它格式的 companion（SDK 需求会随之回来）"
        );
    }
}

/// The `test-support` feature is allowed only in the `[dev-dependencies]` of shells; in a
/// regular dependency it would leak test-only process hooks into product builds.
#[test]
fn test_support_is_never_a_normal_dependency() {
    for package in ["hifishifter-plugin", "hifishifter-clap"] {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../Cargo.toml");
        let output = Command::new(env!("CARGO"))
            .args(["tree", "--manifest-path"])
            .arg(&manifest)
            .args(["--edges", "normal", "--offline", "-p", package])
            .output()
            .expect("cargo tree must run");
        assert!(output.status.success(), "cargo tree -p {package} failed");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            !text.contains("test-support"),
            "{package} 的常规依赖图出现了 test-support：它只允许在外壳的 \
             [dev-dependencies] 里启用（见 hifishifter-plugin::test_support 的文档）"
        );
    }
}
