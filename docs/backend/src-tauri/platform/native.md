# native.rs

Source: `backend/src-tauri/src/platform/native.rs`

Native bridge (Android): system file picker, safe-area insets and system bars.

## The three things it solves, and why only here

1. **System file picker.** `rfd` does not compile on mobile targets (its backends are only
   gtk/macos/win32), and wry 0.57's `RustWebChromeClient` does not implement
   `onShowFileChooser`, so `<input type="file">` does nothing on Android and
   `FileDialog::pick_file` returns `None` on mobile. **Import media, open project and save
   as** all depend on a picker, which is the root cause of "many mobile features do not
   work". SAF can only be launched from the native side.
2. **Safe area.** `enableEdgeToEdge()` lets the WebView extend under the status bar and the
   gesture bar, while Android WebView `env(safe-area-inset-*)` reflects only the cutout and
   not the system bars, so the `--qt-safe-*` CSS stays 0 on real devices. Real insets can
   only come from `WindowInsets`.
3. **System bar icon brightness.** The app theme is independent of the system night mode, so
   the app has to tell the system itself.

## Boundary discipline

This module is "the last centimetre of platform difference": it does **only** the three
things above, no business decisions, and it does not decide which directory a file lands in
(that is `super::paths`). The Kotlin side materialises a URI into a real file in the cache
and the Rust side decides where to classify it, so each side owns one thing and they cannot
diverge.

## Thread constraint (the easiest trap)

**Never call `run_mobile_plugin` from the main thread.** wry's `dispatch` only pushes a
closure into the `MainPipe` and writes a byte to the pipe (`wry/src/android/main_pipe.rs`);
the **main thread** message loop picks it up and runs it, while `run_mobile_plugin` blocks
the **calling thread** waiting for the result. Calling it on the main thread means waiting
for yourself: the app freezes with no log at all.

Tauri **synchronous** commands run on the main thread (on Android the WebView IPC thread is
the main thread), so every command that reaches the native bridge must be `async` +
`spawn_blocking` (same reason as the dialogs section of `commands.rs`). In this module:

- `pick_files` / `save_to_location` are only called inside the blocking pool;
- `insets` / `set_system_bars` are called by the three **async** commands
  `get_surface_profile` / `get_surface_insets` / `set_system_bars`;
- `export_dir` **only reads a cache** (`EXPORT_DIR`) prefetched by a background thread
  started in setup. It is used by places such as `platform::paths::documents_dir` that may
  run inside synchronous commands, so it must never block.

## Desktop and iOS

On desktop `init()` returns an **empty plugin** (no native class registered) and all queries
return zero values or errors; on iOS they return errors too (the repository has no iOS
native bridge yet). All call sites sit inside `#[cfg(not(desktop))]` branches, so the desktop
path is byte-for-byte unchanged.

## `Insets`

Unit is **CSS px (= Android dp)**. Integers rather than floats because the value is only
written into a CSS custom property (`--qt-inset-top: 24px`), sub-pixels are meaningless
there, and integers allow direct equality, which the listener uses to avoid duplicate
dispatches.

## `Bridge`

The handle of the native bridge. When registration fails (for example `gen/android` is an
old version without the Kotlin class) it is not put into state, so every call site gets
`None` instead of crashing: mobile degrades to "feature unavailable + one error log", not a
white screen.

## `init`

Must be registered through `Builder::plugin`, otherwise Rust cannot get the handle. On
desktop there is no native class to register, so `api` is consumed explicitly instead of
renaming it to `_api` (which would have to be renamed back in the Android branch). The class
name is `<identifier with dots turned into slashes>/<Class>`, resolved by tauri with the
activity ClassLoader (see tauri's `register_android_plugin`). The export directory does not
change during the app lifetime, so it is prefetched once at startup, on a background thread
(see `warm_export_dir`).

Why not panic when the Kotlin class is missing: it usually means `gen/android` is output of
an earlier generation (no `NativeBridgePlugin.kt`). The app should still start, so the UI
opens and the user sees "import unavailable" instead of a black screen.

## `insets`

The current window's safe area; zero on desktop and iOS (CSS `env()` is correct there). The
Kotlin command is **synchronous** (it returns a cached value), so it does not block waiting
for user action; even so it is called on a tokio thread, never on the main thread.

## `EXPORT_DIR`

Why a cache instead of asking native every time: `export_dir` is called by
`platform::paths::documents_dir`, which runs inside **synchronous** commands such as
`get_export_audio_defaults` / `preview_export_audio_plan`, and calling the native bridge on
the main thread deadlocks (see the thread constraint). The directory does not change during
the app lifetime, so one prefetch is enough.

## `warm_export_dir`

Prefetches the export directory in the background (called once by plugin setup). Why a
thread: setup runs on the main thread, and a direct call would deadlock. On a background
thread the bridge's `dispatch` is queued to the main thread, the main thread carries on
(setup returns, the event loop starts), the message is picked up and run, and the thread
gets the result and writes the cache.

## `export_dir`

A directory the user can find in the system file manager. Why native supplies it instead of
`app.path().document_dir()`: the latter is `Android/data/<pkg>/files/Documents`, which is
**invisible** in the system Files app since Android 11; native gives
`Android/media/<pkg>/HiFiShifter`, same app and zero permissions but not hidden (see the
comment of `NativeBridgePlugin.exportDir`). It **only reads the cache**: with a cold cache it
returns `None` and the caller falls back to `document_dir` (the old behaviour). The cache is
warmed by `warm_export_dir` at startup and is long in place when the user opens an export
dialog.

## `PickFilesResponse::canceled`

When the user cancels, the native side returns `{ "canceled": true }` instead of an error.
`invoke.reject` leaves only a string error on the Rust side, indistinguishable from "reading
the file failed", which would turn a cancel into a red bar in the UI.

## `pick_files`

Opens the system file picker; returns an empty list when the user cancels.

The parameter is extensions, not MIME types: callers (`platform::dialog` and
`pick_files_bytes`) only hold rfd-style extension lists. Putting extensions directly into
SAF's `EXTRA_MIME_TYPES` makes DocumentsUI think no file matches, so every item in the
picker is greyed out and untappable with no hint. The translation happens here once, so
neither call site needs to know SAF's taste (see `platform::mime`).

It blocks here because the user must choose in the system picker and Rust has to wait for
the result. All call sites are inside `spawn_blocking` or `async` commands (never the main
thread), symmetric with the blocking semantics of `rfd::FileDialog::pick_file` on desktop.

The Android block is the whole function body (the sibling `#[cfg(not(target_os =
"android"))]` block is compiled out), hence an expression instead of `return`: clippy's
`needless_return` watches exactly this.
