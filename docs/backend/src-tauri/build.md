# build.rs

Source: `backend/src-tauri/build.rs`

Build script of the app crate: product version injection, runtime library search paths,
ONNX Runtime staging, frontend build and resource checks.

## `target_os`

Why not `cfg!(target_os = ...)`: the build script is compiled for the **host**, so
`cfg!(target_os)` in the script answers "which machine am I building on", not "who am I building
for". The two differ when cross-compiling: building an Android package on Windows makes
`cfg!(target_os = "windows")` true, so `stage_ort_linux_so` would be skipped, `copy_directml_dll`
would run, and MSVC's `/DELAYLOAD` would be put on Android's link line. Each of these surfaces as
a link error unrelated to the project. The only correct source is cargo's
`CARGO_CFG_TARGET_OS`.

## `link_runtime_search_paths`

Why it must be here: the build script of `hifishifter-kernel` does print `-Wl,-rpath,$ORIGIN`,
but the kernel is only an rlib, and cargo **discards** `cargo:rustc-link-arg` for non-cdylib/bin
targets (the comment in `hifishifter-plugin/build.rs` describes the same phenomenon in more
detail). This crate produces the `HiFiShifter` binary, so the arg must be emitted here. Without
it `readelf -d` shows no RPATH at all, `ldd` reports `libSoundTouchDLL.so` and
`libwebgpu_dawn.so` as "not found", and linuxdeploy fails at "Deploying dependencies for existing
files".

Two paths for two layouts:

- dev `target/release/`: the binary sits next to both `.so` files, so `$ORIGIN` suffices;
- AppImage: the binary is in `usr/bin/`, and Tauri puts resources in `usr/lib/HiFiShifter/`.

macOS is analogous. When `build_soundtouch()` moved into the kernel, the apple rpath it carried
reached only the kernel's own test binary (link args do not cross crates). The app was left with
the single `../Frameworks` entry added by the tauri bundler, and dyld could not find the ORT dylib
(`libwebgpu_dawn.dylib`) under `Resources/macos`; the packaging self-check caught this. Four
paths:

- `../Frameworks`: SoundTouch (`bundle.macOS.frameworks`);
- `../Resources`: SoundTouch fallback (`bundle.macOS.files`);
- `../Resources/macos`: ORT dylib (the staging area of `stage_ort_macos_dylibs`);
- `@executable_path`: plain cargo runs (`target/<triple>/release`).

### 16 KB page alignment (Android)

Why it is required: from Android 15 a device can be configured with 16 KB pages, and Google Play
**requires** native libraries of apps with targetSdk >= 35 to support 16 KB pages (hard
requirement from 2025-11). The NDK r27 aarch64 linker still defaults to 4 KB (`llvm-readelf -l`
shows LOAD segments with `Align 0x1000`), so the library cannot be loaded at all on a 16 KB-page
device (`dlopen failed`), with no hint at build time. NDK r28 changed the default to 16 KB.

Why it is written here and not as rustflags in `.cargo/config.toml`: the repo's
`.cargo/config.toml` already records the lesson that per-target rustflags are baked into the
fingerprint of **every dependency crate**, so changing one forces a full rebuild.
`cargo:rustc-link-arg` only affects the targets produced by this crate (`libbackend_lib.so` is
one) and is printed only for the android target, so the desktop link line does not change by a
single byte.

## `stage_ort_linux_so`

ort-sys (`copy-dylibs`) places the `.so` files of the downloaded package as symlinks in
`target/<profile>/`. The executable has it as `DT_NEEDED` (Linux GPU goes through WebGPU/Dawn),
but the AppImage's `usr/bin/` does not contain it, so linuxdeploy reports
`Could not find dependency: libwebgpu_dawn.so`. macOS's `stage_ort_macos_dylibs()` solves the
same problem; this is the Linux counterpart.

## `main`

`rerun-if-env-changed` is required for `HIFISHIFTER_SKIP_NATIVE_BUILD`: cargo reruns a build
script only when sources change by default. Without it, the most common local flow, "type-check
once under `HIFISHIFTER_SKIP_NATIVE_BUILD=1`, then build normally", would reuse the output that
contains only empty placeholder files, and the 0-byte DLLs would be found only at resource
validation or at run time, although the root cause was just that the build script did not rerun.

The native builds were moved to `backend/hifishifter-kernel/build.rs`:

- `build_world_static()`: the Rust wrapper of WORLD lives in the kernel and needs those C++
  symbols; left in the app's build.rs, the kernel's test binary and the plugin would fail with
  LNK2019.
- `build_vslib()`: `vslib.rs` is now in the kernel and `#[link(name = "vslib_x64")]` is a
  link-time dependency; left in the app, linking the kernel alone from the plugin fails with
  LNK1181.
- `build_signalsmith_stretch()` and `build_soundtouch()`: the native libraries are dependencies
  of the **kernel** (`sstretch` / `soundtouch` modules), and the plugin is a different build
  target; left here, linking the kernel alone from the plugin would fail.

The kernel is a dependency of the app, so the app's final link still carries those libraries.

The comctl32 `/DELAYLOAD` setting is a runtime check, not `#[cfg]`: `/DELAYLOAD` is a **link
arg** that applies to the target platform. Cross-compiling Android on Windows makes
`cfg!(target_os = "windows")` (host) true, and the MSVC flags would end up on Android's link
line as a series of link errors unrelated to comctl32. The target platform must be read from
`CARGO_CFG_TARGET_OS`.

## `build_frontend`

The `npm` check deliberately uses the host criterion: npm runs on the **build machine**
regardless of the target platform; cross-compiling an Android package on Windows still calls
Windows' `npm.cmd`. This is the opposite direction from the functions above (which ask for the
target); do not "unify" them.

## `allow_missing_models_in_dev_build`

The decision depends on which weight files exist under `resources/`, so the script must rerun
after `fetch-models`; otherwise dev builds keep using the `bundle.resources=[]` written when the
weights were missing.
