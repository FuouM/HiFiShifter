//! Phase-two architecture guard: the plug-in pulls in no Tauri / wry / app / cpal; the native
//! WebView2 embedding of the original GUI is allowed.
//!
//! Design notes: docs/backend/hifishifter-plugin/tests/no_tauri_in_dependency_tree.md

use std::process::Command;

/// All plug-in crates of the workspace whose dependency tree must be guarded (a list, so a new
/// format crate forgotten here is not left unguarded).
const PLUGIN_CRATES: &[&str] = &[
    "hifishifter-plugin",
    "hifishifter-plugin-core",
    "hifishifter-vst3",
    "hifishifter-clap",
];

fn assert_clean_tree(package: &str, all_features: bool) {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let mut args = vec!["tree", "--edges", "normal", "--prefix", "none", "--offline"];
    if all_features {
        args.push("--all-features");
    }
    args.extend(["-p", package]);
    let output = Command::new(env!("CARGO"))
        .args(args)
        .args(["--manifest-path", &format!("{manifest}/Cargo.toml")])
        .output()
        .expect("cargo tree must run");
    assert!(output.status.success(), "cargo tree failed: {output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    for banned in ["tauri", "wry", "HiFiShifter", "cpal"] {
        let hit = text.lines().any(|line| {
            line.split_whitespace()
                .next()
                .is_some_and(|name| name.starts_with(banned))
        });
        assert!(
            !hit,
            "{package} 依赖树（all-features={all_features}）里出现了 `{banned}` 家族 —— 插件 crate 不可引入 app 事件循环/设备"
        );
    }
}

#[test]
fn the_plugin_dependency_tree_contains_no_tauri_stack() {
    for package in PLUGIN_CRATES {
        assert_clean_tree(package, false);
    }
}

/// `--edges normal` covers only default-feature edges; an `--all-features` variant pins optional
/// dependencies pulled in by other features.
#[test]
fn the_plugin_dependency_tree_contains_no_tauri_stack_with_all_features() {
    for package in PLUGIN_CRATES {
        assert_clean_tree(package, true);
    }
}
