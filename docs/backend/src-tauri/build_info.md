# build_info.rs

Source: `backend/src-tauri/src/build_info.rs`

Build-time git information, baked into the binary by `build.rs` through `rustc-env`. The readers
live in `hifishifter_kernel::build_info`, because the plugin must report the same build identity;
writing one set on each side would inevitably diverge (the plugin side long lacked the commit and
the repository link because of that). This module only adds the product version and forwards
everything else.

## Why the version is not `CARGO_PKG_VERSION`

The single source of the product version is `src-tauri/tauri.conf.json`, injected by `build.rs`
as `HFS_PRODUCT_VERSION`. Reading this crate's `CARGO_PKG_VERSION` would introduce a second copy:
the standalone app and the plugin "About" dialogs would each read their own copy, and changing one
would report different versions (this has happened once). The remaining copies are pinned by
`hifishifter-plugin/tests/version_parity.rs`.
