# lib.rs

Source: `backend/src-tauri/src/lib.rs`

Crate root of the Tauri app: lint policy, module wiring, the `run()` entry point and the
window/lifecycle glue. This page holds the rationale that used to sit in the comments.

## Clippy policy

CI once used `RUSTFLAGS: "-Awarnings"`, which silenced the warnings of the **whole
workspace**; 190 clippy warnings stayed invisible for a long time (some were dead code and
always-true assertions). That was removed. Instead the consciously accepted style lints
are listed one by one in the `#![allow(...)]` block, so **defect** lints stay at the
default warning level and are no longer drowned in noise. Each entry is a judgement, not a
shortcut:

- `too_many_arguments`: audio/DSP functions naturally need a group of related parameters
  (buffer, length, sample rate, gain, ...). Forcing them into a struct only turns call
  sites into struct literals without adding expressiveness.
- `neg_cmp_op_on_partial_ord`: `!(x > 0.0)` is **deliberate NaN semantics**: any
  comparison with NaN is false, so the negation is true, which is exactly "invalid values
  count as inactive". `partial_cmp` would turn one plain expression into a three-arm match
  that is easier to get wrong.
- `doc_lazy_continuation`: doc continuation indentation is pure layout.
- `manual_checked_ops`: `if d != 0 { a / d }` equals `a.checked_div(d)`; the former matches
  the style of the surrounding explicit boundary checks in numeric code.
- `len_without_is_empty`: these cache structures do not implement `Default`/`is_empty`
  semantics; adding `is_empty` would only satisfy the lint.

## `debug_eprintln!`

Hot-path debug log: goes through `log::debug!` into the shared log pipeline, so a disabled
level costs no formatting. Use `HIFISHIFTER_LOG=debug` to switch it on temporarily. Defined
at the crate root for all submodules (engine worker, snapshot, pitch, ...).

## `alloc_probe` (test-only allocation metering)

The acceptance criterion of "importing very long audio must not blow up memory" is that
the peak working set is decoupled from the source length. That can only be verified by
really measuring allocations; comparing output curves or frame counts cannot cover it. The
allocator is replaced only in test builds (`#[cfg(test)]`); release binaries use the system
allocator and pay nothing at run time.

`measure_peak_alloc` measures the **newly added peak resident allocation** (bytes) while `f`
runs. The baseline is the live byte count when `f` is entered, so the result reflects only
`f`'s own cost. Precondition: the counters are process-wide, so no other thread may
allocate during the call and users must run serially. CI and local runs both use
`--test-threads=1` for workspace tests (see `.github/workflows/build.yml`) for exactly this
reason. Call site: the real-time mix allocation gate in `audio_engine::mix::tests`: the
audio callback (`render_callback_f32`) walks frame by frame into
`mix_snapshot_clips_into_scratch`, and that path must allocate nothing.

## `webview2_accelerators` gating

The module used to be gated by `all(feature = "vslib", target_arch = "x86_64")` as well,
so "Windows build without vslib" and "Windows ARM64 build" both failed to compile (the call
site in `platform/window.rs` checks only windows while the module did not exist). The module
depends only on WebView2 COM interfaces, not on vslib or the architecture, hence only
`target_os = "windows"`.

## `app_directories_override`

Installs the user-level directories computed by the kernel into Tauri's
`appDirectoriesOverride`.

Why this switch instead of patching each API: Tauri's `app_config_dir` / `app_data_dir` /
`app_local_data_dir` / `app_cache_dir` / `app_log_dir` **and the default WebView data
directory on Windows/Linux** all read from this one place. Patching call sites one by one
means the missed one shows up only as "some cache is written to the old directory again",
and nobody investigates something that raises no error.

Why both data and config are set: Tauri's `app_data_dir` is "roaming data" and lives in
the same home as the settings; without setting it Tauri would fall back to a directory
named after the bundle identifier, which is exactly the layer we want to remove.

## `run`

- Logging for mobile: desktop logging is initialised in `main.rs`, but mobile **has no
  `main.rs`** (the Tauri mobile entry is here). Without this call mobile has no log at all:
  no directory, no logger, no panic hook, and no evidence when users report problems. The
  function is idempotent (`Once`).
- One-time layout migration (fallback call): the authoritative call is at the very top of
  `main()` (before logging); calling it again makes **every** start path (tests, future
  CLIs) safe. When the marker exists it is a single `stat`, negligible cost.
- Directory override is injected before the Builder (see `app_directories_override`). Do
  **not** set `dataDirectory` in the window config: Tauri documents that it is not
  affected by the override, and setting it would keep the WebView data in the old place.
- The native bridge plugin is registered unconditionally: on desktop it is an **empty
  plugin**. Only the `#[cfg(target_os = "android")]` branch instantiates the Kotlin class,
  so desktop builds link no native dependency and expose no JS command. Registering or not
  only decides "does the handle exist", which is exactly the situation mobile should
  degrade in when it is missing (see `platform::native`).
- Model location is resolved by the kernel: the shared model library first (shared with the
  ARA plugin), then built from this bundle's copy (same-volume hard link, zero extra bytes),
  and only then the copy inside the bundle. Registering `resource_dir()/models` directly
  meant that installing both the app and the plugin necessarily kept two identical copies
  of the models. It goes through `platform::resources` because `resource_dir()` on Android
  returns `"asset://localhost/"`, a WebView protocol URL rather than a file system path
  (`getResourcesDir` in Tauri's `PathPlugin.kt` returns that constant). Joining `models`
  onto it gives a path whose `exists()` is always false, and models would be silently
  unavailable. The platform layer first materialises the bundled resources into real
  files on Android.
- Main thread heartbeat: a background thread posts an "I am alive" closure to the event
  loop every 250 ms; posted but not executed means the main thread is occupied. It is the
  only mechanism that can answer "which command was the main thread running" when the
  crash scene has no stack (see `diagnostics/main_thread_beat.rs`).
- Model session warm-up (never blocks the UI thread): session build plus the first
  inference smoke test take seconds on GPU (DirectML), about 4 s from start to interactive
  with DirectML against about 1 s on CPU. If that work ran on the UI thread, the frontend
  init command, the engine worker or snapshot building, frontend initialisation and all IPC
  would block. Only a background warm-up thread is **dispatched** here: the UI is
  interactive immediately, the three model sessions are built in the background, and by the
  first render or playback they are usually ready (`is_available` is a non-blocking
  optimistic query that does not trigger a build).
- Mobile does not warm up: warming holds the weights and workspaces of **all three**
  sessions at once (about +600 MB peak on desktop measurements). Mobile memory limits are
  1 to 1.5 GB, and three resident sessions would get the app killed at "open the app".
  Mobile builds whichever session is used instead.
- No extra `hifishifter` path segment: `app_cache_dir()` is already the user cache
  directory (via the override injected by `app_paths`); appending another level would give
  `cache/hifishifter/waveform_peaks_cache`, which is redundant and disagrees with the
  location written in the schema.
- Render cache and waveform cache share the same user cache root so "reopening a project
  does not resynthesise" has a persistent location; the concrete settings (switch /
  capacity / custom directory) are pushed when the UI settings are applied (see
  `load_ui_settings` below).
- Config directory: the path is computed by the kernel, not `app.path().app_config_dir()`.
  The ARA plugin has no Tauri (the dependency-tree guard forbids it) and must compute the
  **same** directory itself; otherwise the two shapes each keep settings and appearance,
  shortcuts and language chosen in the app would not apply in the plugin. The kernel
  computes it once and both sides call it, so there is no second place to get it wrong. The
  result corresponds one to one to Tauri's historical layout (see the module comment of
  `config_location`).
- Failure to resolve the config directory is logged at error level: all "save settings"
  paths are `if let Some(dir) = state.config_dir.get()` and silently skip. The user would
  see "changes revert after restart" with nothing in the log. This really happened on
  mobile: the Android sandbox root could not be computed (see
  `app_paths::android_sandbox`), so all preferences failed to persist, even the log
  verbosity.
- Startup sync of process-level defaults: drag-drop import, v<4 project migration, etc. can
  happen before `get_ui_settings`, so the frontend cannot be assumed to have pulled the
  settings first. Likewise the render cache config is synced at startup, since opening a
  project (file association, command line project path) may precede `get_ui_settings`.
- Window state restore is skipped as a whole on mobile: window geometry is given by the
  system and changes with rotation, `set_size` / `set_position` are either ignored or
  misbehave under split screen, and the "intersect with monitors" algorithm below degrades
  to "centre" on platforms without enumerable monitors, which would perform a pointless
  window operation on every cold start.
- Position restore: the restored rectangle must overlap a connected monitor enough,
  otherwise it falls back to centring inside the primary monitor. Saved values are logical
  pixels, converted back to physical pixels with the same scale as `set_position(Logical)`
  before the intersection test, so what is validated is the real landing spot. This handles
  two incidents: a monitor unplugged or re-arranged after saving, and parking coordinates
  (e.g. -25600) written by historic versions while the window was minimised. The fallback
  uses the primary monitor (the first connected one when missing), centred, with the size
  clamped to that monitor, and never lets the window land off-screen ("invisible at
  startup").
- The mode bits go to the platform layer: `set_fullscreen` / `maximize` are not compiled on
  mobile targets (see `platform::window::apply_window_mode`).
- Browser-level WebView2 shortcuts (Ctrl+Plus/Minus zoom, Ctrl+F find, F5 refresh, ...) are
  disabled: the page cannot cancel them and they steal application shortcuts (fine-tuning
  parameter lines with Ctrl+= / Ctrl+-). It is independent of window state restore and
  therefore sits outside the `cfg_dir` block. It moved into the platform layer because it
  carries `cfg(target_os = "windows")` and business code may not contain platform checks
  (see the `platform` module docs).
- Unsaved-session import material: only session directories used within the last 7 days are
  kept. By session and not by file because one session directory is "one unsaved edit" whose
  files reference each other; deleting by file age would leave half a project. Runs on a
  background thread, does not block startup.
- Main window `Destroyed` exits the app (not `CloseRequested`, which the frontend's
  "unsaved changes" confirmation can intercept). Otherwise child windows such as appearance
  settings would keep the process alive, leaving child windows that cannot be closed after
  the main window is gone; `exit` first closes all remaining windows synchronously, then
  runs the engine/session cleanup of `RunEvent::Exit`.
- Window state capture: minimised (Windows parks the window at physical -32000, which at
  125% scale converts to the -25600 logical pollution), maximised/fullscreen (the geometry
  is the monitor bounds, not the window geometry) and hidden windows cannot yield a
  meaningful geometry. Geometry fields stay `None`, so `save_window_state` keeps the last
  good values and only updates the flags; the next normal close refreshes the geometry.
- Always save logical pixels: `outer_position()` / `inner_size()` return physical pixels
  while restore interprets them as Logical. Without conversion on 125%/150% scaled screens
  the window would grow by the scale factor and drift on every restart.
- Session footer: a normal exit also leaves one line, to tell it from "the log was
  truncated". Before exit the render cache's pending write queue (`onExit` / `manual`
  modes and in-flight writes) is drained with a timeout so a broken disk cannot block exit.
- macOS: Finder double-click / "Open with HiFiShifter" arrives as a LaunchServices Apple
  Event, not process argv. It must be caught here, otherwise opening a second project while
  the app runs does nothing; on cold start it must queue until the frontend listener is
  ready.

## Tests

- The directory override must equal the kernel-computed paths **item by item**. The kernel
  guarantees "it computed correctly"; this guarantees "it really got installed into
  Tauri". Between them is only the single assignment in `app_directories_override`, and the
  symptom of missing it (a cache written back to the old per-user directory) raises no
  error. Roaming data shares one home with the settings, otherwise `app_data_dir` brings
  the identifier layer back.
- The window config must **not** contain `dataDirectory`. It is the only item that
  `appDirectoriesOverride` cannot control; anyone adding it to isolate one window's data
  would keep that WebView's data in the old location for good, with no error.
