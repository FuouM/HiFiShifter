# lib.rs

Source: `backend/build-support/src/lib.rs`

Build-script helpers shared by the workspace crates, consumed as a `[build-dependencies]`
crate. It depends on nothing but std, because a build script compiles before its own crate
and this crate must never need the kernel or any other workspace member.

- `git_info`: bakes the commit, dirty flag and GitHub link into the crate that reads them
  (`hifishifter_kernel::build_info`).
- `product_version`: injects `HFS_PRODUCT_VERSION` from `src-tauri/tauri.conf.json`.
- `link_runtime_search_paths`: the `$ORIGIN` / `@loader_path` search path of a cdylib.

## `link_runtime_search_paths`

Makes the cdylib depend only on shared libraries inside its own bundle, never on an absolute
path from the build environment.

Why the crate that produces the cdylib must call it: cargo discards `cargo:rustc-link-arg`
for targets that are not a cdylib or bin. The kernel is an rlib, so putting the argument in
its build script leaves no RPATH at all in the output (`readelf -d` shows none), and `ldd`
reports `libwebgpu_dawn.so` and `libSoundTouchDLL.so` as "not found".

Why `$ORIGIN` and not `LD_LIBRARY_PATH`: the plugin runs inside the host process, which is
the user's environment. The only thing we may change is our own ELF dynamic section. The
macOS equivalent is `@loader_path`, because Mach-O has no process-level search path.

Layouts: on Linux the module and its two `.so` files sit together in
`Contents/x86_64-linux/`. On macOS the layout is `Contents/MacOS/HiFiShifter` plus
`Contents/Frameworks/*.dylib`.
