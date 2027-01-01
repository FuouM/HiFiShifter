// Clippy policy: consciously accepted style lints; rationale in docs/backend/src-tauri/lib.md.
#![allow(
    // DSP functions naturally take related parameter groups.
    clippy::too_many_arguments,
    // `!(x > 0.0)` is deliberate NaN semantics (NaN compares false, so invalid is inactive).
    clippy::neg_cmp_op_on_partial_ord,
    // Doc continuation indentation is pure layout.
    clippy::doc_lazy_continuation,
    // `if d != 0 { a / d }` matches the surrounding explicit boundary checks.
    clippy::manual_checked_ops,
    // These cache structures have no `is_empty` semantics.
    clippy::len_without_is_empty,
)]

/// Hot-path debug log via `log::debug!` (no formatting cost when disabled); switch on with
/// `HIFISHIFTER_LOG=debug`. Defined at the crate root for all submodules.
macro_rules! debug_eprintln {
    ($($arg:tt)*) => {
        log::debug!($($arg)*);
    }
}

/// Throttled error: same semantics as [`log_warn_limited!`], at error level.
macro_rules! log_error_limited {
    ($($arg:tt)*) => {
        $crate::logging::emit_limited(log::Level::Error, file!(), line!(), format_args!($($arg)*))
    };
}

// Tests that cross the app / kernel boundary live in the app (they need both sides).
mod build_info;
#[cfg(test)]
mod project_tests;
#[cfg(test)]
mod renderer_cross_checks;
/// The TS port's parity harness, shared with the kernel's `tests/ts_port_*.rs`; loaded
/// once here for the app crate's `ts_port` test modules.
#[cfg(test)]
#[path = "../../hifishifter-kernel/tests/ts_port_support/mod.rs"]
mod ts_port_support;
// App-layer event sink: wraps Tauri's `AppHandle` as the kernel's `EventSink`; kernel
// modules no longer reference `tauri::` directly.
mod app_events;
// Process-level diagnostics: main-thread heartbeat / current command / hang dump.
mod diagnostics;
pub mod logging;
mod zip_util;
// Linux desktop pre-launch preparation; called once by `main` after logging init, before GTK.
#[cfg(target_os = "linux")]
pub mod linux_desktop;

mod audio_engine;
pub(crate) mod commands;
mod launch_args;
mod link_bridge;
#[cfg(target_os = "macos")]
mod macos_menu;
mod mcp;
mod render_scheduler;

/// CLI entrypoint for the App's compatibility `--mcp-stdio` bridge.
///
/// The implementation lives in `hifishifter_mcp::bridge` so the small
/// `hfs-mcp-bridge` binary shipped with the plug-in uses the same resolver.
pub fn run_mcp_stdio_cli(args: &[String]) -> Result<(), String> {
    let dir = hifishifter_kernel::app_paths::local_data_dir()
        .map(|root| root.join("mcp").join("instances"));
    hifishifter_mcp::bridge::run_stdio_cli(args, dir.as_deref())
}
/// Platform layer: form / capability / facade. The only place allowed to use
/// `cfg(target_os)` (see `scripts/checks/check-platform-boundary.py`).
pub mod platform;
mod recording;

// ── Test-only allocation metering ───────────────────────────────────────────
// The global allocator is replaced only in test builds; release pays nothing.
#[cfg(test)]
pub(crate) mod alloc_probe {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);

    pub struct CountingAllocator;

    impl CountingAllocator {
        fn record_add(bytes: usize) {
            let live = LIVE.fetch_add(bytes, Ordering::Relaxed) + bytes;
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        fn record_sub(bytes: usize) {
            LIVE.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null() {
                Self::record_add(layout.size());
            }
            ptr
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            Self::record_sub(layout.size());
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let ptr = unsafe { System.alloc_zeroed(layout) };
            if !ptr.is_null() {
                Self::record_add(layout.size());
            }
            ptr
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
            if !new_ptr.is_null() {
                Self::record_sub(layout.size());
                Self::record_add(new_size);
            }
            new_ptr
        }
    }

    /// Measures the newly added peak resident allocation (bytes) while `f` runs.
    ///
    /// Precondition: the counters are process-wide, so no other thread may allocate during
    /// the call; run tests serially (`--test-threads=1`, see `.github/workflows/build.yml`).
    pub fn measure_peak_alloc<T>(f: impl FnOnce() -> T) -> (T, usize) {
        let base = LIVE.load(Ordering::Relaxed);
        PEAK.store(base, Ordering::Relaxed);
        let out = f();
        let peak = PEAK.load(Ordering::Relaxed);
        (out, peak.saturating_sub(base))
    }
}

#[cfg(test)]
#[global_allocator]
static TEST_ALLOCATOR: alloc_probe::CountingAllocator = alloc_probe::CountingAllocator;

mod project_fragment;
mod state;
// Gated by `target_os = "windows"` only: it depends on WebView2 COM, not on vslib or arch.
#[cfg(target_os = "windows")]
mod webview2_accelerators;

/// Internal pure-function exports used by integration tests (tests/).
///
/// Kept unconditional (no feature gate): comctl32.dll is delay-loaded via
/// build.rs, so the lib unit-test harness runs natively on Windows and
/// these helpers are only needed by the tests/ integration targets.
#[doc(hidden)]
pub mod __test_internals {
    pub use hifishifter_kernel::pitch_analysis::curve::trim_and_resample_midi;
    // REAPER export round-trips: rate/multi-take export regressions run via
    // the integration targets (loop_semantics / reaper_export_rates).
    pub use crate::state::{
        Clip, SplitTransitionDurationUnit, SplitTransitionMode, SplitTransitionOptions,
        TimelineState,
    };
    pub use hifishifter_kernel::interchange::reaper::export::build_reaper_clipboard;
    pub use hifishifter_kernel::interchange::reaper::parser::parse_clipboard_bytes;

    /// Consumed playback window (forward [ss, ss+len·r) / reverse [se−len·r, se)).
    pub fn playback_window_sec(c: &Clip) -> (f64, f64) {
        crate::state::clip_playback_window_sec(c)
    }

    /// Directional leading silence (forward: window start; reverse: window
    /// end past the media end).
    pub fn leading_silence_sec(c: &Clip, media_total_sec: Option<f64>) -> f64 {
        crate::state::clip_leading_silence_sec(c, media_total_sec)
    }

    /// Window arguments for trim_and_resample_midi (non-loop reverse is
    /// redirected to [se−len·r, se]).
    pub fn pitch_trim_window_sec(c: &Clip) -> (f64, f64) {
        crate::state::clip_pitch_trim_window_sec(c)
    }
}

use hifishifter_kernel::sync::MutexExt;
#[cfg(target_os = "macos")]
use tauri::Emitter;
use tauri::Manager;

// The model path registry lives in `hifishifter-kernel` (write-once); the host knows where
// the models are installed, the kernel does not know Tauri's `path()`.
pub use hifishifter_kernel::model_paths::{
    fcpe_onnx_path, hnsep_model_dir, nsf_hifigan_model_dir, set_fcpe_onnx_path,
    set_hnsep_model_dir, set_nsf_hifigan_model_dir,
};

// Single computation point of the user-level directories (shared with the plugin) and the
// one-time layout migration; re-exported for `main.rs`, which runs it before logging init.
pub use hifishifter_kernel::{app_paths, app_paths_migrate};

pub fn nsf_hifigan_onnx_probe() -> Result<String, String> {
    // Probe ONNX model availability.
    #[cfg(feature = "onnx")]
    {
        hifishifter_kernel::nsf_hifigan_onnx::probe_load().map(|_| "ok".to_string())
    }
    #[cfg(not(feature = "onnx"))]
    {
        Err("onnx feature disabled".to_string())
    }
}

/// Run the inference-device benchmark and return the serialized results.
/// Used by the in-app benchmark dialog and by the `--benchmark` CLI flag.
pub fn run_vocoder_benchmark_cli() -> Result<String, String> {
    #[cfg(feature = "onnx")]
    {
        let results = hifishifter_kernel::nsf_hifigan_onnx::run_benchmark()?;
        serde_json::to_string_pretty(&results)
            .map_err(|e| format!("failed to serialize benchmark results: {e}"))
    }
    #[cfg(not(feature = "onnx"))]
    {
        Err("onnx feature disabled".to_string())
    }
}

/// Installs the kernel-computed user-level directories into Tauri's `appDirectoriesOverride`.
///
/// Data and config are both set; see the design notes.
fn app_directories_override() -> Option<tauri::utils::config::AppDirectoriesOverride> {
    use tauri::utils::config::{AppDirectoriesOverride, AppDirectoryOverrides};

    let config = hifishifter_kernel::app_paths::config_dir();
    let local_data = hifishifter_kernel::app_paths::local_data_dir();
    let cache = hifishifter_kernel::app_paths::cache_dir();
    let log = hifishifter_kernel::app_paths::log_dir();
    if config.is_none() && local_data.is_none() && cache.is_none() && log.is_none() {
        return None;
    }
    Some(AppDirectoriesOverride::Directories(AppDirectoryOverrides {
        data: config.clone(),
        config,
        local_data,
        cache,
        log,
    }))
}

fn apply_app_directories_override(app: &mut tauri::utils::config::AppConfig) {
    match app_directories_override() {
        Some(value) => app.app_directories_override = Some(value),
        // Minimal environment (no APPDATA/HOME): keep Tauri's default locations.
        None => log::warn!("app directories unavailable; keeping Tauri's default locations"),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Logging: the only init point on mobile (desktop inits in `main.rs`); idempotent (`Once`).
    platform::logging::init();

    // One-time layout migration (fallback call; the authoritative one is at the top of `main()`).
    hifishifter_kernel::app_paths_migrate::ensure_layout_v2().log_summary("app");

    // The render scheduler starts passes through this hook (it does not depend on commands).
    render_scheduler::install_pass_starter(commands::playback::start_background_render);

    // Directory override, injected before the Builder. Never set `dataDirectory` in the
    // window config: it is not affected by the override.
    let mut context = tauri::generate_context!();
    apply_app_directories_override(&mut context.config_mut().app);

    let builder = tauri::Builder::default();
    // macOS disables Tauri's default menu (we build a localised one); see
    // `platform::window::uses_custom_app_menu`.
    let builder = if platform::window::uses_custom_app_menu() {
        builder.enable_macos_default_menu(false)
    } else {
        builder
    };
    builder
        .manage(state::AppState::default())
        .manage(link_bridge::LinkBridge::default())
        .manage(mcp::McpControl::default())
        .plugin(tauri_plugin_opener::init())
        // Native bridge (Android file picker / safe area / system bars); registered
        // unconditionally, an empty plugin on desktop (see `platform::native`).
        .plugin(platform::native::init())
        .setup(|app| {
            // macOS app menu; the platform layer checks the platform internally.
            platform::window::install_app_menu(app)?;
            // Models are resolved by the kernel (shared library first, then the bundle copy).
            // Go through `platform::resources`: on Android `resource_dir()` is a WebView URL,
            // not a file system path.
            match platform::resources::models_root(app.handle()) {
                Ok(models_dir) => {
                    match hifishifter_kernel::model_store::resolve_and_register(&models_dir) {
                        // The kernel describes the origin (source, directory, version, freshness)
                        Ok(origin) => log::info!("models: {}", origin.describe()),
                        // Unavailable models must not block startup; inference reports its errors.
                        Err(error) => log::warn!("models unavailable: {error}"),
                    }
                }
                Err(error) => log::warn!("models unavailable: {error}"),
            }

            let state = app.state::<state::AppState>();

            // Parse the project path from the process arguments (file association double-click).
            let startup_project_path =
                launch_args::extract_project_path_from_args(std::env::args_os());
            // Override only when argv gives a path: macOS `RunEvent::Opened` may arrive before
            // setup and has already written pending; None must not erase it.
            if startup_project_path.is_some() {
                state.set_pending_startup_project_path(startup_project_path);
            }

            // Expose app handle for background workers.
            let _ = state.app_handle.set(app.handle().clone());

            // App-layer AppHandle outlet (window/path/state) plus the kernel event sink.
            app_events::install(app.handle());
            if let Some(sink) = app_events::event_sink() {
                let _ = state.events.set(sink);
            }
            // Kernel-to-host callbacks (background render switch / request); before kernel workers.
            let _ = app_events::install_host_callbacks();

            // Main-thread heartbeat (see diagnostics/main_thread_beat.rs).
            diagnostics::main_thread_beat::install(app.handle());

            // One-time platform layer setup: audio session, window form, process memory budget.
            platform::init(app.handle());

            // The engine worker fetches the handle lazily from `app_events::app_handle()`.

            // Model session warm-up on background threads, never on the UI thread. Skipped on
            // mobile (memory: three resident sessions); sessions are built on first use there.
            if !platform::is_mobile() {
                hifishifter_kernel::nsf_hifigan_onnx::ensure_background_prewarm();
                hifishifter_kernel::fcpe_onnx::ensure_background_prewarm();
                hifishifter_kernel::hnsep_onnx::ensure_background_prewarm();
            }

            // Prefer the OS-level app cache dir so peaks persist across runs.
            // `app_cache_dir()` is already the app cache root (via the `app_paths` override);
            // do not append another `hifishifter` level.
            let base = app
                .path()
                .app_cache_dir()
                .unwrap_or_else(|_| hifishifter_kernel::hfspeaks_v2::default_cache_dir());
            let dir = base.join("waveform_peaks_cache");
            {
                let mut d = state
                    .waveform_cache_dir.lock_or_recover();
                *d = dir.clone();
            }
            let _ = hifishifter_kernel::hfspeaks_v2::ensure_cache_dir(&dir);

            // The render cache shares the user cache root; its settings are pushed when the UI
            // settings are applied (see load_ui_settings below).
            let render_cache_base = base.join("render_cache");
            hifishifter_kernel::render_cache::init(render_cache_base);

            // Load the persisted recent-project list. The config directory is computed by the
            // kernel (shared with the ARA plugin), not `app_config_dir()`; see `config_location`.
            match hifishifter_kernel::config_location::resolve_and_create(None) {
                Ok(cfg_dir) => {
                    let recent = hifishifter_kernel::config::load_recent(&cfg_dir);
                    {
                        let mut p = state.project.lock_or_recover();
                        p.recent = recent;
                    }
                    let _ = state.config_dir.set(cfg_dir);
                }
                // Must be loud: every "save settings" path silently skips without a config dir.
                Err(error) => log::error!(
                    "user config directory unavailable: {error} — settings will NOT persist in this session"
                ),
            }

            // Sync process-level defaults at startup: imports and v<4 migrations can run
            // before `get_ui_settings`, so the frontend cannot be assumed to have pulled settings.
            if let Some(cfg_dir) = state.config_dir.get() {
                let ui = hifishifter_kernel::config::load_ui_settings(cfg_dir);
                hifishifter_kernel::config::set_loop_new_clips_default(ui.loop_new_clips);
                hifishifter_kernel::config::set_sync_edits_across_takes(ui.sync_edits_across_takes);
                // Render cache config too: a project opened early must honour it.
                hifishifter_kernel::render_cache::apply_settings(&ui.render_cache);
            }

            // Try to restore the saved window state (best effort). Skipped on mobile, where the
            // system owns the window geometry.
            if platform::window::supports_window_state() {
            if let Some(cfg_dir) = state.config_dir.get() {
                if let Some(win) = app.get_webview_window("main") {
                    let ws = hifishifter_kernel::config::load_window_state(cfg_dir);
                    let scale = win.scale_factor().unwrap_or(1.0);

                    // Size: apply only when valid (None keeps the tauri.conf.json default).
                    if let (Some(w), Some(h)) = (ws.width, ws.height) {
                        let _ = win.set_size(tauri::Size::Logical(tauri::LogicalSize {
                            width: w,
                            height: h,
                        }));
                    }

                    // Position: the restored rectangle must visibly overlap a connected monitor,
                    // otherwise centre on the primary one. Saved values are logical pixels,
                    // converted to physical with the current scale before the test (it checks
                    // the real landing spot). Handles unplugged monitors and parked coordinates.
                    if let (Some(x), Some(y)) = (ws.x, ws.y) {
                        let probe_w = ws.width.map(|w| w * scale).unwrap_or_else(|| {
                            win.inner_size().map(|s| s.width as f64).unwrap_or(1200.0)
                        });
                        let probe_h = ws.height.map(|h| h * scale).unwrap_or_else(|| {
                            win.inner_size().map(|s| s.height as f64).unwrap_or(800.0)
                        });
                        let probe = hifishifter_kernel::config::PhysicalRect {
                            x: x as f64 * scale,
                            y: y as f64 * scale,
                            width: probe_w,
                            height: probe_h,
                        };
                        let monitor_bounds = |m: &tauri::Monitor| hifishifter_kernel::config::PhysicalRect {
                            x: m.position().x as f64,
                            y: m.position().y as f64,
                            width: m.size().width as f64,
                            height: m.size().height as f64,
                        };
                        let monitors = win.available_monitors().unwrap_or_default();

                        // Monitor with the largest visible overlap with the restored rectangle
                        let mut anchor: Option<(hifishifter_kernel::config::PhysicalRect, f64)> = None;
                        for m in &monitors {
                            let bounds = monitor_bounds(m);
                            let (ow, oh) = hifishifter_kernel::config::overlap_size(&probe, &bounds);
                            if ow < hifishifter_kernel::config::MIN_VISIBLE_OVERLAP_W
                                || oh < hifishifter_kernel::config::MIN_VISIBLE_OVERLAP_H
                            {
                                continue;
                            }
                            let area = ow * oh;
                            let better = match &anchor {
                                Some((_, best_area)) => area > *best_area,
                                None => true,
                            };
                            if better {
                                anchor = Some((bounds, area));
                            }
                        }

                        match anchor {
                            Some((bounds, _)) => {
                                // Position valid; clamp the size when it exceeds that monitor
                                if let (Some(w), Some(h)) = (ws.width, ws.height) {
                                    let (cw, ch) = hifishifter_kernel::config::clamp_size_to_bounds(
                                        w * scale,
                                        h * scale,
                                        &bounds,
                                    );
                                    if cw < w * scale - 0.5 || ch < h * scale - 0.5 {
                                        let _ = win.set_size(tauri::Size::Physical(
                                            tauri::PhysicalSize {
                                                width: cw.round() as u32,
                                                height: ch.round() as u32,
                                            },
                                        ));
                                    }
                                }
                                let _ = win.set_position(tauri::Position::Logical(
                                    tauri::LogicalPosition {
                                        x: x as f64,
                                        y: y as f64,
                                    },
                                ));
                            }
                            None => {
                                // Fallback: centre on the primary monitor (first connected one if
                                // missing), size clamped to it; never leave the window off-screen.
                                let fallback = win
                                    .primary_monitor()
                                    .ok()
                                    .flatten()
                                    .or_else(|| monitors.first().cloned());
                                if let Some(m) = fallback {
                                    let bounds = monitor_bounds(&m);
                                    let (cw, ch) = hifishifter_kernel::config::clamp_size_to_bounds(
                                        probe_w, probe_h, &bounds,
                                    );
                                    let _ =
                                        win.set_size(tauri::Size::Physical(tauri::PhysicalSize {
                                            width: cw.round() as u32,
                                            height: ch.round() as u32,
                                        }));
                                    let (px, py) =
                                        hifishifter_kernel::config::centered_position((cw, ch), &bounds);
                                    let _ = win.set_position(tauri::Position::Physical(
                                        tauri::PhysicalPosition { x: px, y: py },
                                    ));
                                }
                            }
                        }
                    }

                    // Mode bits go to the platform layer (`platform::window::apply_window_mode`).
                    platform::window::apply_window_mode(
                        &win,
                        ws.fullscreen.unwrap_or(false),
                        ws.maximized.unwrap_or(false),
                    );
                }
            }
            } // `platform::window::supports_window_state()`

            // Disable WebView2 browser-level shortcuts (zoom, find, refresh) that steal app
            // shortcuts; independent of window state restore, hence outside the `cfg_dir` block.
            if let Some(win) = app.get_webview_window("main") {
                platform::window::configure_main_webview(&win);
            }

            // Clean up temp files left by the last run (background thread, does not block startup).
            hifishifter_kernel::temp_manager::cleanup_stale_temp_files();

            // Unsaved-session import material: keep only session directories used within 7 days
            // (by session, not by file: files inside a session reference each other).
            std::thread::spawn(|| {
                let Some(root) = hifishifter_kernel::app_paths::local_data_dir() else {
                    return;
                };
                let (removed, bytes) = hifishifter_kernel::media_paths::prune_unsaved_sessions(
                    &root,
                    hifishifter_kernel::media_paths::UNSAVED_SESSION_TTL,
                );
                if removed > 0 {
                    log::info!(
                        "[import] pruned {removed} expired unsaved session(s), freed {:.1} MB",
                        bytes as f64 / (1024.0 * 1024.0)
                    );
                }
            });

            mcp::initialize_from_preferences(app.handle());
            mcp::maybe_start_from_args(app.handle(), std::env::args());

            Ok(())
        })
        // Save the window state to the config directory on CloseRequested.
        .on_window_event(|win, event| {
            // The main window really being destroyed exits the app (CloseRequested may be
            // intercepted by the frontend's unsaved-changes prompt). `exit` closes all remaining
            // windows first, then runs the `RunEvent::Exit` cleanup.
            if let tauri::WindowEvent::Destroyed = event {
                if win.label() == "main" {
                    win.app_handle().exit(0);
                }
                return;
            }

            if let tauri::WindowEvent::CloseRequested { .. } = event {
                // Save state for the main window only
                if win.label() != "main" {
                    return;
                }

                let maximized = win.is_maximized().unwrap_or(false);
                let fullscreen = win.is_fullscreen().unwrap_or(false);
                let minimized = win.is_minimized().unwrap_or(false);
                let visible = win.is_visible().unwrap_or(true);
                let mut x_opt = None;
                let mut y_opt = None;
                let mut w_opt = None;
                let mut h_opt = None;
                // Minimised (parked at -32000), maximised/fullscreen and hidden windows have no
                // meaningful geometry: leave the fields None so `save_window_state` keeps the
                // last good values and only updates the flags.
                if !minimized && !maximized && !fullscreen && visible {
                    // Save logical pixels: `outer_position()`/`inner_size()` are physical while
                    // restore reads Logical, so the window would drift by the scale every restart.
                    let scale = win.scale_factor().unwrap_or(1.0);
                    if let Ok(pos) = win.outer_position() {
                        let logical: tauri::LogicalPosition<f64> = pos.to_logical(scale);
                        x_opt = Some(logical.x.round() as i32);
                        y_opt = Some(logical.y.round() as i32);
                    }
                    if let Ok(size) = win.inner_size() {
                        let logical: tauri::LogicalSize<f64> = size.to_logical(scale);
                        w_opt = Some(logical.width);
                        h_opt = Some(logical.height);
                    }
                }

                if let Some(cfg_dir) = win.app_handle().state::<state::AppState>().config_dir.get()
                {
                    let ws = hifishifter_kernel::config::WindowState {
                        x: x_opt,
                        y: y_opt,
                        width: w_opt,
                        height: h_opt,
                        maximized: Some(maximized),
                        fullscreen: Some(fullscreen),
                    };
                    hifishifter_kernel::config::save_window_state(cfg_dir, &ws);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::host_link_list,
            commands::host_link_open,
            commands::host_link_refresh,
            commands::host_link_submit,
            commands::host_link_release,
            commands::core_commands::ping,
            commands::core_commands::get_about_info,
            commands::pitch_progress_commands::get_clip_pitch_data,
            commands::formant_commands::analyze_clip_formants,
            commands::syllable_commands::get_clip_syllable_spans,
            commands::syllable_commands::cancel_clip_syllable_analysis,
            commands::syllable_commands::analyze_clip_syllables,
            commands::syllable_commands::get_param_block_view,
            commands::syllable_commands::set_param_block_edits,
            commands::syllable_commands::restore_game_param_blocks,
            commands::core_commands::get_runtime_info,
            commands::core_commands::consume_startup_project_path,
            commands::core_commands::mark_frontend_ready,
            commands::core_commands::set_ui_locale,
            commands::core_commands::get_timeline_state,
            commands::core_commands::get_timeline_state_lite,
            commands::core_commands::set_transport,
            commands::project_commands::close_window,
            commands::core_commands::undo_timeline,
            commands::core_commands::redo_timeline,
            commands::core_commands::history_step,
            commands::core_commands::history_seek,
            commands::core_commands::begin_undo_group,
            commands::core_commands::end_undo_group,
            commands::core_commands::get_history_state,
            commands::core_commands::set_history_position,
            commands::core_commands::record_param_selection_step,
            commands::core_commands::set_project_save_undo_history,
            commands::project_commands::get_project_meta,
            commands::project_commands::new_project,
            commands::project_commands::open_project_dialog,
            commands::project_commands::open_project,
            commands::recording_commands::import_project_dialog,
            commands::recording_commands::import_project,
            commands::project_commands::set_project_notes,
            commands::notebook_commands::seal_project_notes_history,
            commands::notebook_commands::notebook_put_asset,
            commands::notebook_commands::notebook_read_asset,
            commands::notebook_commands::notebook_list_assets,
            commands::notebook_commands::notebook_remove_asset,
            commands::notebook_commands::notebook_prune_assets,
            commands::notebook_commands::notebook_read_file_base64,
            commands::notebook_commands::notebook_read_clipboard_payload,
            commands::notebook_commands::notebook_write_clipboard_payload,
            commands::notebook_commands::notebook_read_clipboard_image,
            commands::notebook_commands::notebook_export_document,
            commands::notebook_commands::notebook_save_asset_as,
            commands::project_commands::save_project,
            commands::project_commands::list_projects,
            commands::project_save_commands::save_project_as,
            commands::project_save_commands::pick_project_save_path,
            commands::project_save_commands::save_project_to_path,
            commands::notebook_commands::get_auto_backup_settings,
            commands::notebook_commands::save_auto_backup_settings,
            commands::notebook_commands::run_timed_auto_backup,
            commands::recording_commands::get_recording_settings,
            commands::recording_commands::save_recording_settings,
            commands::recording_commands::get_recording_devices,
            commands::recording_commands::get_recording_apps,
            commands::recording_commands::start_recording,
            commands::recording_commands::stop_recording,
            commands::recording_commands::get_recording_state,
            commands::recording_commands::set_project_base_scale,
            commands::recording_commands::set_project_custom_scale,
            commands::recording_commands::set_project_stretch_settings,
            commands::recording_commands::set_project_timeline_settings,
            commands::timeline_clipboard_commands::set_timeline_tempo_map,
            commands::dialogs_commands::open_audio_dialog,
            commands::dialogs_commands::open_audio_dialog_multi,
            commands::dialogs_commands::open_audio_dialog_for_source,
            commands::file_browser_commands::get_media_audio_streams,
            commands::dialogs_commands::pick_output_path,
            commands::dialogs_commands::pick_directory,
            commands::dialogs_commands::open_midi_dialog,
            commands::waveform_commands::get_root_mix_waveform_peaks_segment,
            commands::waveform_commands::get_track_mix_waveform_peaks_segment,
            commands::waveform_commands::clear_waveform_cache,
            commands::waveform_commands::get_waveform_mipmap_binary,
            commands::waveform_commands::preload_waveform_mipmap,
            commands::waveform_commands::batch_get_waveform_mipmap,
            commands::voicebank_commands::voicebank_scan,
            commands::voicebank_commands::voicebank_save,
            commands::voicebank_commands::voicebank_audio,
            commands::voicebank_commands::voicebank_import,
            commands::timeline_commands::import_audio_item,
            commands::timeline_commands::import_audio_bytes,
            commands::timeline_commands::add_track,
            commands::timeline_commands::add_track_tree,
            commands::timeline_commands::remove_track,
            commands::timeline_commands::duplicate_track,
            commands::timeline_commands::move_track,
            commands::timeline_commands::set_track_state,
            commands::timeline_commands::select_track,
            commands::timeline_commands::set_project_length,
            commands::timeline_commands::get_track_summary,
            commands::params_commands::get_param_frames,
            commands::params_commands::set_param_frames,
            commands::params_commands::restore_param_frames,
            commands::params_commands::convert_mix_param,
            commands::params_commands::stretch_track_linked_params,
            commands::timeline_commands::add_clip,
            commands::timeline_commands::create_clips_bulk,
            commands::params_commands::get_static_param,
            commands::params_commands::set_static_param,
            commands::timeline_commands::remove_clip,
            commands::timeline_commands::remove_clips,
            commands::timeline_commands::move_clip,
            commands::timeline_commands::move_clips,
            commands::timeline_commands::get_clip_linked_params,
            commands::timeline_commands::apply_clip_linked_params,
            commands::timeline_commands::set_clip_state,
            commands::timeline_commands::set_clips_state_bulk,
            commands::gain_preview::set_gain_preview,
            commands::gain_preview::clear_gain_preview,
            commands::timeline_commands::set_clip_active_take,
            commands::timeline_commands::cycle_clip_takes,
            commands::timeline_commands::pack_clips_into_takes,
            commands::timeline_commands::explode_clip_takes,
            commands::timeline_commands::duplicate_clip_take,
            commands::timeline_commands::remove_clip_take,
            commands::timeline_commands::rename_clip_take,
            commands::timeline_commands::set_clip_take_reversed,
            commands::timeline_commands::set_clip_take_channel_mode,
            commands::timeline_commands::scan_and_convert_fake_stereo,
            commands::timeline_commands::add_clip_take_from_media,
            commands::timeline_commands::import_media_files_as_takes,
            commands::timeline_commands::duplicate_clips_bulk,
            commands::timeline_commands::replace_clip_source,
            commands::timeline_commands::check_source_files_changed,
            commands::timeline_commands::search_source_file_replacements,
            commands::timeline_commands::split_clip,
            commands::timeline_commands::split_clips_at,
            commands::timeline_commands::analyze_clip_silence,
            commands::timeline_commands::remove_clip_silence,
            commands::timeline_commands::close_track_gaps,
            commands::timeline_commands::glue_clips,
            commands::timeline_commands::group_clips,
            commands::timeline_commands::ungroup_clips,
            commands::timeline_commands::toggle_group_disabled,
            commands::timeline_commands::convert_clips_to_pitch_reference,
            commands::timeline_commands::update_pitch_reference,
            commands::timeline_commands::select_clip,
            commands::timeline_clipboard_commands::copy_timeline_clips,
            commands::timeline_clipboard_commands::copy_timeline_tracks,
            commands::timeline_clipboard_commands::paste_timeline_clipboard,
            commands::timeline_clipboard_commands::has_timeline_clipboard,
            commands::timeline_clipboard_commands::clipboard_kind,
            commands::clipboard::write_clipboard_text,
            commands::clipboard::write_system_clipboard_object,
            commands::clipboard::read_system_clipboard_object,
            commands::synth_commands::load_default_model,
            commands::synth_commands::load_model,
            commands::synth_commands::set_pitch_shift,
            commands::synth_commands::process_audio,
            commands::synth_commands::synthesize,
            commands::synth_commands::save_synthesized,
            commands::synth_commands::save_separated,
            commands::synth_commands::export_audio_advanced,
            commands::synth_commands::cancel_export_audio,
            commands::synth_commands::get_export_audio_defaults,
            commands::synth_commands::preview_export_audio_plan,
            commands::synth_commands::quick_export_selected_clips,
            commands::playback_commands::set_metronome,
            commands::playback_commands::play_original,
            commands::playback_commands::stop_audio,
            commands::playback_commands::get_playback_state,
            commands::playback_commands::start_background_render,
            commands::playback_commands::cancel_background_render,
            commands::pitch_progress_commands::get_pitch_analysis_progress,
            commands::pitch_progress_commands::get_syllable_analysis_progress,
            commands::diagnostics_commands::open_log_folder,
            commands::diagnostics_commands::pick_diagnostics_output_path,
            commands::diagnostics_commands::export_diagnostics,
            commands::diagnostics_commands::export_layout_json,
            commands::diagnostics_commands::export_theme_json,
            commands::diagnostics_commands::export_vibrato_presets_json,
            commands::diagnostics_commands::log_frontend_error,
            commands::onnx_status_commands::get_onnx_status,
            commands::onnx_status_commands::get_onnx_diagnostic,
            commands::onnx_status_commands::get_vslib_status,
            commands::onnx_status_commands::run_vocoder_benchmark,
            commands::onnx_status_commands::get_gpu_devices,
            commands::onnx_status_commands::get_dml_adapters,
            commands::file_browser_commands::list_directory,
            commands::file_browser_commands::stat_paths,
            commands::file_browser_commands::collect_folder_media,
            commands::file_browser_commands::create_directory,
            commands::file_browser_commands::rename_path,
            commands::file_browser_commands::delete_paths,
            commands::file_browser_commands::get_audio_file_info,
            commands::file_browser_commands::read_audio_preview,
            commands::file_browser_commands::search_files_recursive,
            commands::file_browser_commands::reveal_paths_in_file_manager,
            commands::file_browser_commands::open_path_with_default_app,
            commands::file_browser_commands::transliterate,
            commands::vocalshifter_commands::open_vocalshifter_dialog,
            commands::vocalshifter_commands::import_vocalshifter_project,
            commands::vocalshifter_commands::paste_vocalshifter_clipboard,
            commands::reaper_commands::open_reaper_dialog,
            commands::reaper_commands::import_reaper_project,
            commands::reaper_commands::paste_reaper_clipboard,
            commands::reaper_commands::has_reaper_clipboard,
            commands::cache_commands::get_render_cache_stats,
            commands::cache_commands::clear_render_cache,
            commands::cache_commands::open_render_cache_dir,
            commands::cache_commands::reveal_export_paths,
            commands::processor_caps_commands::get_processor_params,
            commands::midi_commands::get_midi_tracks,
            commands::midi_commands::read_midi_clipboard_to_memory,
            commands::midi_commands::import_midi_to_pitch,
            commands::midi_commands::import_midi_as_clip,
            commands::midi_commands::import_midi_as_take,
            commands::midi_commands::get_midi_take,
            commands::midi_commands::edit_midi_take,
            commands::midi_commands::create_midi_clip,
            commands::midi_commands::replace_midi_take,
            commands::midi_commands::split_midi_clip_tracks,
            commands::midi_commands::export_midi_take,
        commands::midi_commands::copy_midi_take,
        commands::midi_commands::copy_midi_notes,
        commands::midi_commands::paste_midi_notes,
            commands::midi_commands::set_midi_pitch_source,
            commands::midi_commands::attach_midi_pitch_source,
            commands::midi_commands::set_midi_preview,
            commands::midi_commands::bake_midi_pitch_source,
            commands::midi_commands::read_midi_file_notes,
            commands::midi_commands::read_midi_file_summary,
            commands::midi_commands::replace_midi_clip_data,
            commands::dialogs_commands::pick_midi_output_path,
    commands::dialogs_commands::save_output_to_location,
    commands::dialogs_commands::pick_files_bytes,
            commands::midi_export_commands::export_pitch_to_midi,
            commands::midi_export_commands::preview_pitch_midi_export,
            commands::midi_export_commands::get_pitch_midi_export_progress,
            commands::midi_export_commands::cancel_pitch_midi_export,
            commands::ui_settings_commands::get_ui_settings,
            commands::ui_settings_commands::save_ui_settings,
            commands::ui_settings_commands::ui_kv_dump,
            commands::ui_settings_commands::ui_kv_put,
            commands::ui_settings_commands::ui_kv_delete,
            commands::log_settings_commands::get_log_settings,
            commands::log_settings_commands::set_log_settings,
            commands::surface_commands::get_surface_profile,
    commands::surface_commands::set_system_bars,
    commands::surface_commands::get_surface_insets,
            commands::get_mcp_status,
            commands::set_mcp_enabled,
            commands::set_mcp_permissions,
            commands::set_mcp_preferences,
            commands::test_mcp_connection,
            commands::get_mcp_guide_info,
            commands::get_mcp_view,
            commands::acknowledge_mcp_view,
            commands::reply_mcp_view,
        ])
        .build(context)
        .expect("error while building tauri application")
        .run(|app_handle, event| match event {
            tauri::RunEvent::Exit => {
                app_handle.state::<mcp::McpControl>().stop();
                // Session footer: a normal exit leaves a line, to tell it from a truncated log.
                crate::logging::write_session_footer("shutdown");
                // Drain the render cache write queue before exit, with a timeout.
                if !hifishifter_kernel::render_cache::flush_blocking(std::time::Duration::from_secs(3)) {
                    log::warn!("[render_cache] pending writes did not drain before exit timeout");
                }

                // Shut down audio engine: stop meter thread, send Shutdown to
                // worker threads, and drop the channel sender so all worker
                // threads exit their recv loops.
                let state = app_handle.state::<state::AppState>();
                crate::recording::shutdown(state.inner());
                state.audio_engine.shutdown();

                // Force-drop all ONNX sessions to release GPU memory before exit.
                hifishifter_kernel::nsf_hifigan_onnx::drop_shared_session();
                hifishifter_kernel::fcpe_onnx::drop_shared_session();
                hifishifter_kernel::hnsep_onnx::drop_shared_session();
            }
            // macOS: Finder "open with" arrives as a LaunchServices Apple Event, not argv; it
            // must be caught here (queue until the frontend listens on cold start).
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Opened { urls } => {
                let state = app_handle.state::<state::AppState>();
                log::info!("[open] received {} LaunchServices URL(s)", urls.len());
                let supported_count = urls
                    .iter()
                    .filter(|url| launch_args::path_from_open_url(url).is_some())
                    .count();
                if supported_count > 1 {
                    log::warn!(
                        "[open] multiple supported files; opening only the first of {supported_count}"
                    );
                }
                let Some(path) = launch_args::pick_supported_open_url(&urls) else {
                    log::warn!("[open] no supported project/media path in Opened event");
                    return;
                };
                let path = path.to_string_lossy().into_owned();
                if state.is_frontend_ready() {
                    if state.pending_startup_project_path_matches(&path) {
                        log::info!(
                            "[open] same path already queued; frontend consume will handle it"
                        );
                        return;
                    }
                    let payload = serde_json::json!({ "path": path });
                    match app_handle.emit("hs:external-project-open", payload) {
                        Ok(()) => log::info!("[open] emitted hs:external-project-open"),
                        Err(error) => {
                            log::error!("[open] failed to emit external project event: {error}");
                            state.set_pending_startup_project_path(Some(path));
                        }
                    }
                } else {
                    log::info!("[open] frontend not ready; queued pending startup path");
                    state.set_pending_startup_project_path(Some(path));
                }
            }
            _ => {}
        });
}

#[cfg(test)]
mod path_layout_tests {
    use super::*;

    /// The directory override must equal the kernel-computed paths item by item.
    #[test]
    fn the_directory_override_matches_the_kernel_layout() {
        let mut app = tauri::utils::config::AppConfig::default();
        apply_app_directories_override(&mut app);
        let Some(tauri::utils::config::AppDirectoriesOverride::Directories(dirs)) =
            app.app_directories_override
        else {
            panic!("expected a per-directory override");
        };
        assert_eq!(dirs.config, hifishifter_kernel::app_paths::config_dir());
        assert_eq!(
            dirs.local_data,
            hifishifter_kernel::app_paths::local_data_dir()
        );
        assert_eq!(dirs.cache, hifishifter_kernel::app_paths::cache_dir());
        assert_eq!(dirs.log, hifishifter_kernel::app_paths::log_dir());
        // Roaming data shares the settings home, or `app_data_dir` regains the identifier layer.
        assert_eq!(dirs.data, dirs.config);
    }

    /// No window config may set `dataDirectory`: `appDirectoriesOverride` cannot control it.
    #[test]
    fn no_window_pins_its_own_data_directory() {
        for (label, raw) in [
            ("tauri.conf.json", include_str!("../tauri.conf.json")),
            (
                "tauri.windows.conf.json",
                include_str!("../tauri.windows.conf.json"),
            ),
            (
                "tauri.macos.conf.json",
                include_str!("../tauri.macos.conf.json"),
            ),
            (
                "tauri.linux.conf.json",
                include_str!("../tauri.linux.conf.json"),
            ),
        ] {
            let config: serde_json::Value =
                serde_json::from_str(raw).unwrap_or_else(|e| panic!("{label}: {e}"));
            if let Some(windows) = config
                .pointer("/app/windows")
                .and_then(|value| value.as_array())
            {
                for window in windows {
                    assert!(
                        window.get("dataDirectory").is_none(),
                        "{label} 里某个窗口设了 dataDirectory：它不受 appDirectoriesOverride 影响"
                    );
                }
            }
        }
    }
}
