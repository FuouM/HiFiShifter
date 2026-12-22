//! The single source of the product version: `src-tauri/tauri.conf.json`.
//!
//! Design notes: docs/backend/build-support/product_version.md

use std::path::Path;

/// Reads the product version and injects it via `rustc-env` for `env!("HFS_PRODUCT_VERSION")`.
///
/// Falls back to `fallback` when the config file is missing or unreadable; never fails the
/// build.
pub fn emit(manifest_dir: &Path, fallback: &str) {
    let config = manifest_dir.join("../src-tauri/tauri.conf.json");
    println!("cargo:rerun-if-changed={}", config.display());
    let version = std::fs::read_to_string(&config)
        .ok()
        .and_then(|text| first_json_version(&text))
        .unwrap_or_else(|| fallback.to_string());
    println!("cargo:rustc-env=HFS_PRODUCT_VERSION={version}");
}

/// Returns the value of the first `"version": "..."` in the JSON text.
fn first_json_version(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("\"version\"") else {
            continue;
        };
        let rest = rest.trim_start().strip_prefix(':')?;
        let value = rest.trim().trim_start_matches('"');
        let end = value.find('"')?;
        let version = &value[..end];
        if !version.is_empty() {
            return Some(version.to_string());
        }
    }
    None
}
