# version_parity.rs

Source: `backend/hifishifter-plugin/tests/version_parity.rs`

Version parity guard: the plug-in crate must share one product version with the standalone app.

## Why this test exists

The plug-in version is **user visible**: the About dialog of the ARA editor reports it, and the
installer writes it into the DisplayVersion of "Programs and Features". The old version script
changed only the four app files for a long time, and the plug-in stayed at `0.1.0`, so one
product reported two version numbers in two forms and the version recorded by the installer did
not match the app either.

## Why a test and not only a script fix

Fixing the script only solves "this time it is right"; a missed update produces no symptom
until the user sees the wrong version in the About dialog. The test turns a missed update red
immediately.

## Criteria (two layers)

1. `HFS_PRODUCT_VERSION` injected by `build.rs` (the value the About dialog of both forms
   really uses) must equal the **single source** `src-tauri/tauri.conf.json`.
2. The other copies (`tauri.conf.dist-dev.json`, `[workspace.package]` at the workspace root,
   `package.json`, `package-lock.json`) must all equal the plug-in's `CARGO_PKG_VERSION`.

Any mismatch means `scripts/release/version.py` missed a file.

## Version extraction

The first version assignment in a file is taken, compatible with JSON (`"version": "x"`) and
TOML (`version = "x"`). `[workspace.package]`, `tauri.conf.json` and `package.json` all keep the
version near the top of the file as "the first `version` key that appears", so no real parser is
needed.

## The manifest must cover every product version crate

`version-sources.json` is the single manifest shared by writing and checking. If a new crate is
added but forgotten in the manifest, `--check` stays green until the user sees an old version in
About. This test turns "is it listed" into a structural fact.

Members inheriting `version.workspace = true` have their version only at the workspace root
(pinned by the first test), but each member has its own version entry in `Cargo.lock`; if the
manifest misses one, a `--locked` build fails after a version bump.
