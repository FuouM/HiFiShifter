# resources.rs

Source: `backend/src-tauri/src/platform/resources.rs`

Locating and materialising bundled resources (models).

## Why `resource_dir()` cannot be used directly

On desktop and iOS it is a real file system path, but on **Android it is not**: in tauri's
`PathPlugin.kt`, `getResourcesDir` returns the constant `"asset://localhost/"` (a custom
WebView protocol URL). Joining `models` onto it gives `asset://localhost/models`, a `Path`
object whose `exists()` is always false, and the kernel's
`model_store::resolve_and_register` silently reports "models unavailable".

On Android the resources must therefore be **materialised** first: the entries under
`assets/` of the APK are extracted on demand into `app_data_dir()/models`, after which the
kernel reads them as ordinary paths.

## Why read the zip directly instead of JNI `AAssetManager`

An APK is a zip. `zip` is already a dependency of this crate (used for project archives), so
materialising needs no new dependency and no JNI context (the latter is initialised in
`tao`, but the API to obtain it changed signatures across several versions of
`ndk-context`; a pure Rust zip read has no such problem).

The APK path is resolved by `android_apk_path`: an environment variable first (debugging /
tests), then `base.apk` recognised from `/proc/self/maps`.

## Import gating

`Path` is only used on the Android materialisation path (`materialize_from_apk`), so that
import follows the cfg; otherwise desktop builds would gain an "unused import" warning, and
warning noise hides real problems.

## `models_root`

The directory callers hand to `hifishifter_kernel::model_store::resolve_and_register`. The
desktop branch is byte-for-byte what it was before the refactor. On iOS `resource_dir()` is a
real directory inside the `.app` bundle and resources are plain files, so no materialisation
is needed.

## `apk_path_for_diagnostics`

Diagnostics only: which APK this materialisation read. Why expose it: "models unavailable"
has two entirely different causes: **not in the package** (the build did not stage the
resources into `assets/`) and **materialisation failed** (the APK path was not recognised).
Without this line in the diagnostic bundle the two look identical on a user's machine.

## `materialize_from_apk`

Materialises `assets/models/**` of the APK into `target`.

The idempotence test is "per-file length equal". Android system cleanup does not touch
`files/`, but the user's "clear storage" in settings does. Length comparison is used instead
of "directory exists": a truncated model file is worse than none, since ORT throws a parse
error unrelated to the root cause when building the session.

Why not a direct `strip_prefix` on the name: `ZipFile::name` in zip 9 returns
`Result<Cow<str>, ZipError>` (non-UTF-8 entry names are reported rather than lossily
converted). `into_owned` also ends the immutable borrow of `entry`, which the following
`std::io::copy(&mut entry, ..)` needs mutably.

Files are written as `.part` and then renamed, so being killed midway never leaves a
"complete" file of the wrong length.

## `android_apk_path`

Locates the APK. Two sources:

1. `HIFISHIFTER_ANDROID_APK`: for debugging and automated tests (on a device it is the
   output of `pm path <pkg>`).
2. `/proc/self/maps`: the app's own native library necessarily appears in the mapping table,
   with a path like `/data/app/~~<hash>/<pkg>-<n>/lib/arm64/libbackend_lib.so`; the
   `base.apk` in the same install directory is the package. This is a dependency-free
   heuristic; when nothing is found it returns `None` and the caller reports an error, never
   guessing a possibly wrong path.

Two layouts are recognised in the maps:

- **APK embedded** (`extractNativeLibs=false`, the AGP 8 default): the dynamic linker mmaps
  the `.so` inside the APK, so the path in the table is the package itself.
- **Extracted** (`extractNativeLibs=true`, or old devices): the package is in the same
  install directory. The search goes up only a bounded number of levels from the `.so`: the
  directory depth in the sandbox is fixed, unbounded upward search is pointless and should
  not run on the startup path.
