# product_version.rs

Source: `backend/build-support/src/product_version.rs`

The single source of the product version is `src-tauri/tauri.conf.json`.

## Why a single source

The product version used to be scattered across `tauri.conf.json`,
`tauri.conf.dist-dev.json`, two `Cargo.toml` files, `package.json` and `package-lock.json`.
The About dialog of each of the two shapes (plugin and standalone app) read the
`CARGO_PKG_VERSION` of its own crate, so changing only one place made the plugin and the
standalone app report different versions (this happened once for real). The reported
version is now collapsed into one file: both build scripts read it from here, and the other
copies are pinned by `tests/version_parity.rs`.

## Usage

```ignore
fn main() {
    hifishifter_build_support::product_version::emit(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        env!("CARGO_PKG_VERSION"),
    );
}
```

## `emit`

`manifest_dir` is the crate's `CARGO_MANIFEST_DIR`; `tauri.conf.json` lives in the sibling
`src-tauri/` directory (both build scripts use the relative path `../src-tauri/...`). When
the file is missing or unreadable, `emit` falls back to `fallback` (the crate's
`CARGO_PKG_VERSION`). A failed version read never aborts the build, because the version is
not a precondition for build correctness.

## `first_json_version`

Deliberately minimal: `tauri.conf.json` is a controlled file, and its version key is the
first `version` and sits near the top.
