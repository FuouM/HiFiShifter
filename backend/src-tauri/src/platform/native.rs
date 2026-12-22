//! Native bridge (Android): system file picker, safe-area insets, system bars.
//!
//! Thread constraint: never call `run_mobile_plugin` from the main thread (the app freezes);
//! the commands that reach the bridge are `async` + `spawn_blocking`.
//!
//! Design notes: docs/backend/src-tauri/platform/native.md

use std::path::{Path, PathBuf};

use serde::Serialize;
// Deserialization is only used by the native bridge responses, all Android-only.
#[cfg(target_os = "android")]
use serde::Deserialize;
use tauri::{
    plugin::{Builder, TauriPlugin},
    Wry,
};
// Only the Android branch touches the handle and `Manager`; unused on desktop.
#[cfg(target_os = "android")]
use tauri::{plugin::PluginHandle, Manager};

/// Safe-area insets of the window, in **CSS px (= Android dp)**. Integers so equality can be
/// compared directly (the listener avoids duplicate dispatches with it).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Insets {
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    pub left: u32,
}

/// Handle of the native bridge. When registration fails it is not put into state, so call
/// sites get `None` instead of crashing.
#[cfg(target_os = "android")]
struct Bridge {
    handle: PluginHandle<Wry>,
}

/// Registers the native bridge plugin; it must be registered through `Builder::plugin`.
pub fn init() -> TauriPlugin<Wry> {
    Builder::new("hifishifter-native")
        .setup(|app, api| {
            // No native class to register on desktop: consume `api` explicitly.
            #[cfg(not(target_os = "android"))]
            let _ = &api;
            #[cfg(target_os = "android")]
            {
                // The class name is resolved by tauri with the activity ClassLoader.
                match api.register_android_plugin("com.arounder.hifishifter", "NativeBridgePlugin")
                {
                    Ok(handle) => {
                        app.manage(Bridge { handle });
                        // The export directory is constant: prefetch once, on a background thread.
                        warm_export_dir(app);
                    }
                    Err(error) => {
                        // Do not panic: the app must still start so the UI can report the failure.
                        log::error!("[native] android bridge unavailable: {error}");
                    }
                }
            }
            let _ = app;
            Ok(())
        })
        .build()
}

#[cfg(target_os = "android")]
fn bridge(app: &tauri::AppHandle) -> Option<&Bridge> {
    app.try_state::<Bridge>().map(|state| state.inner())
}

// ── safe area ───────────────────────────────────────────────────────────────

#[cfg(target_os = "android")]
#[derive(Debug, Default, Deserialize)]
struct InsetsResponse {
    #[serde(default)]
    top: u32,
    #[serde(default)]
    right: u32,
    #[serde(default)]
    bottom: u32,
    #[serde(default)]
    left: u32,
}

/// Safe area of the current window; zero on desktop and iOS (CSS `env()` is correct there).
pub fn insets(app: &tauri::AppHandle) -> Insets {
    #[cfg(target_os = "android")]
    {
        if let Some(bridge) = bridge(app) {
            // Synchronous on the Kotlin side (cached value), still called on a tokio thread.
            if let Ok(response) = bridge
                .handle
                .run_mobile_plugin::<InsetsResponse>("insets", ())
            {
                return Insets {
                    top: response.top,
                    right: response.right,
                    bottom: response.bottom,
                    left: response.left,
                };
            }
        }
    }
    let _ = app;
    Insets::default()
}

// ── system bars ─────────────────────────────────────────────────────────────

#[cfg(target_os = "android")]
#[derive(Debug, Serialize)]
struct SystemBarsRequest {
    dark: bool,
}

/// Switches status/navigation bar icon brightness according to the app theme.
pub fn set_system_bars(app: &tauri::AppHandle, dark: bool) {
    #[cfg(target_os = "android")]
    {
        if let Some(bridge) = bridge(app) {
            if let Err(error) = bridge
                .handle
                .run_mobile_plugin::<serde_json::Value>("setSystemBars", SystemBarsRequest { dark })
            {
                log::warn!("[native] setSystemBars failed: {error}");
            }
        }
    }
    let _ = (app, dark);
}

// ── export directory ────────────────────────────────────────────────────────

#[cfg(target_os = "android")]
#[derive(Debug, Deserialize)]
struct PathResponse {
    path: PathBuf,
}

/// In-process cache of the export directory. Cached because `export_dir` runs inside
/// synchronous commands, where calling the native bridge would deadlock (main thread).
static EXPORT_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Prefetches the export directory in the background (called once by plugin setup); setup
/// runs on the main thread, so a direct call would deadlock.
#[cfg(target_os = "android")]
fn warm_export_dir(app: &tauri::AppHandle) {
    #[cfg(target_os = "android")]
    {
        let Some(bridge) = app
            .try_state::<Bridge>()
            .map(|state| state.inner().handle.clone())
        else {
            return;
        };
        std::thread::spawn(move || {
            match bridge.run_mobile_plugin::<PathResponse>("exportDir", ()) {
                Ok(response) => {
                    let _ = EXPORT_DIR.set(response.path);
                }
                Err(error) => log::warn!("[native] exportDir failed: {error}"),
            }
        });
    }
    let _ = app;
}

/// A directory the user can find in the system file manager (supplied by native because
/// `document_dir` is hidden since Android 11).
///
/// Only reads the cache: a cold cache returns `None` and the caller falls back to
/// `document_dir`. The cache is warmed by [`warm_export_dir`] at startup.
pub fn export_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    let _ = app;
    if let Some(dir) = EXPORT_DIR.get() {
        return Some(dir.clone());
    }
    log::debug!("[native] export dir is not cached yet; the caller falls back");
    None
}

// ── file picker ─────────────────────────────────────────────────────────────

#[cfg(target_os = "android")]
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PickFilesRequest {
    mime_types: Vec<String>,
    multiple: bool,
}

#[cfg(target_os = "android")]
#[derive(Debug, Deserialize)]
struct PickFilesResponse {
    #[serde(default)]
    paths: Vec<PathBuf>,
    /// On cancel the native side returns `{ "canceled": true }` instead of an error.
    #[serde(default)]
    canceled: bool,
}

/// Opens the system file picker; returns an empty list when the user cancels.
///
/// The parameter is extensions, not MIME types; they are translated here once (see
/// `platform::mime`).
pub fn pick_files(
    app: &tauri::AppHandle,
    extensions: &[String],
    multiple: bool,
) -> Result<Vec<PathBuf>, String> {
    #[cfg(target_os = "android")]
    {
        let Some(bridge) = bridge(app) else {
            return Err("native file picker is unavailable on this build".to_string());
        };
        let request = PickFilesRequest {
            mime_types: super::mime::for_extensions(extensions),
            multiple,
        };
        // Blocks until the user chooses; call sites are all in `spawn_blocking` or `async`
        // commands, never on the main thread.
        let response = bridge
            .handle
            .run_mobile_plugin::<PickFilesResponse>("pickFiles", request)
            .map_err(|error| error.to_string())?;
        if response.canceled {
            return Ok(Vec::new());
        }
        // An expression, not `return`: this block is the whole function body (`needless_return`).
        Ok(response.paths)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, extensions, multiple);
        Err("native file picker is unavailable on this platform".to_string())
    }
}

#[cfg(target_os = "android")]
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveToLocationRequest {
    source_path: String,
    file_name: String,
    mime_type: String,
}

#[cfg(target_os = "android")]
#[derive(Debug, Deserialize)]
struct SaveToLocationResponse {
    #[serde(default)]
    canceled: bool,
    #[serde(default)]
    name: String,
}

/// Hands a written file to the location the user picked (SAF); returns the display name, or
/// `None` on cancel.
pub fn save_to_location(
    app: &tauri::AppHandle,
    source: &Path,
    file_name: &str,
    mime_type: &str,
) -> Result<Option<String>, String> {
    #[cfg(target_os = "android")]
    {
        let Some(bridge) = bridge(app) else {
            return Err("native file picker is unavailable on this build".to_string());
        };
        let request = SaveToLocationRequest {
            source_path: source.to_string_lossy().into_owned(),
            file_name: file_name.to_string(),
            mime_type: mime_type.to_string(),
        };
        let response = bridge
            .handle
            .run_mobile_plugin::<SaveToLocationResponse>("saveToLocation", request)
            .map_err(|error| error.to_string())?;
        if response.canceled {
            return Ok(None);
        }
        Ok(Some(response.name))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, source, file_name, mime_type);
        Err("native file picker is unavailable on this platform".to_string())
    }
}

/// Whether this build really has the native bridge attached.
pub fn is_available(app: &tauri::AppHandle) -> bool {
    #[cfg(target_os = "android")]
    {
        bridge(app).is_some()
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        false
    }
}
