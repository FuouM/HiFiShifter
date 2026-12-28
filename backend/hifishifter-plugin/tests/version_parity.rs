//! Version parity guard: the plug-in crate must share one product version with the standalone app.
//!
//! Design notes: docs/backend/hifishifter-plugin/tests/version_parity.md

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    // tests/ -> crate root -> backend/ -> repository root
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repository root")
        .to_path_buf()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Takes the first version assignment in a file, for both JSON (`"version": "x"`) and TOML
/// (`version = "x"`); no real parser is needed since it is the first `version` key.
fn first_version_assignment(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim().trim_start_matches('"');
        let Some(rest) = line.strip_prefix("version") else {
            continue;
        };
        // A JSON key ends with a quote, a TOML key is followed directly by the separator.
        let rest = rest.trim_start().trim_start_matches('"').trim_start();
        let Some(rest) = rest.strip_prefix('=').or_else(|| rest.strip_prefix(':')) else {
            continue;
        };
        // A JSON value ends with `",`, a TOML one with `"`: strip both.
        let value = rest.trim().trim_matches(|c| c == '"' || c == ',');
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

#[test]
fn every_version_source_agrees_with_the_plugin_crate() {
    let root = repo_root();
    let plugin_version = env!("CARGO_PKG_VERSION");

    // The single source of the product version is `src-tauri/tauri.conf.json`; `build.rs` injects
    // it as `HFS_PRODUCT_VERSION`, which both About dialogs read. Pin the injected value to the
    // authoritative file first, then the other copies.
    let authority = {
        let text = read(&root.join("backend/src-tauri/tauri.conf.json"));
        first_version_assignment(&text).expect("tauri.conf.json must declare a version")
    };
    assert_eq!(
        env!("HFS_PRODUCT_VERSION"),
        authority,
        "build.rs 注入的 HFS_PRODUCT_VERSION 必须来自 tauri.conf.json（产品版本的单一来源）"
    );

    let sources = [
        "backend/src-tauri/tauri.conf.json",
        "backend/src-tauri/tauri.conf.dist-dev.json",
        "backend/Cargo.toml",
        "frontend/package.json",
        "frontend/package-lock.json",
    ];

    let mut mismatches = Vec::new();
    for relative in sources {
        let path = root.join(relative);
        let text = read(&path);
        match first_version_assignment(&text) {
            Some(version) if version == plugin_version => {}
            Some(version) => mismatches.push(format!("{relative} = {version}")),
            None => mismatches.push(format!("{relative} = <version not found>")),
        }
    }

    assert!(
        mismatches.is_empty(),
        "版本号不一致：hifishifter-plugin = {plugin_version}，但 {}。\
         运行 python scripts/release/version.py --write {plugin_version} 同步全部来源。",
        mismatches.join("、")
    );
}

/// The version manifest must cover every workspace member (`version-sources.json` is the single
/// manifest for writing and checking). All members inherit `version.workspace = true` but still
/// have their own `Cargo.lock` entry; a missing one fails `--locked` builds after a bump.
#[test]
fn version_sources_cover_every_workspace_member() {
    let root = repo_root();
    let sources = read(&root.join("scripts/release/version-sources.json"));
    let workspace = read(&root.join("backend/Cargo.toml"));
    let members = workspace
        .split_once("members = [")
        .and_then(|(_, rest)| rest.split_once(']'))
        .expect("backend/Cargo.toml must list workspace members")
        .0;
    let lock = read(&root.join("backend/Cargo.lock"));
    let product_version = env!("CARGO_PKG_VERSION");
    let mut covered = 0;
    for member in members.split(',').map(|m| m.trim().trim_matches('"')) {
        if member.is_empty() {
            continue;
        }
        let manifest = read(&root.join("backend").join(member).join("Cargo.toml"));
        assert!(
            manifest.contains("version.workspace = true"),
            "backend/{member}/Cargo.toml 必须写 version.workspace = true（产品版本只有一份）"
        );
        let name = manifest
            .lines()
            .find_map(|line| line.trim().strip_prefix("name = \""))
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap_or_else(|| panic!("backend/{member}/Cargo.toml must name its package"));
        let id = format!("\"id\": \"backend/Cargo.lock ({name})\"");
        assert!(
            sources.contains(&id),
            "version-sources.json 缺少 {name} 的 Cargo.lock 条目；改版本后 --locked 构建会失败"
        );
        let locked = format!("name = \"{name}\"\nversion = \"{product_version}\"\n");
        assert!(
            lock.replace("\r\n", "\n").contains(&locked),
            "backend/Cargo.lock 的 {name} 版本必须等于产品版本 {product_version}"
        );
        covered += 1;
    }
    assert!(covered >= 16, "workspace member list looks truncated");
}
