//! Single computation point of user-level directories and the shared model library, used by
//! the standalone app and the VST3/CLAP plugins.
//!
//! Design notes: docs/backend/hifishifter-kernel/app_paths.md

use std::path::{Component, Path, PathBuf};

pub const PRODUCT_DIR: &str = "HiFiShifter";

/// Layout marker file under the **local data root**: the v2 migration is done.
pub const LAYOUT_MARKER: &str = ".layout-v2.json";

/// Top-level directory name of the historical layout (= the Tauri identifier); only for
/// migration and read-time remapping.
pub const LEGACY_IDENTIFIER: &str = "com.arounder.hifishifter";

#[cfg(windows)]
fn roaming_base() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

/// The Windows **local** data root; falls back to `%USERPROFILE%\AppData\Local` when
/// `LOCALAPPDATA` is missing (minimal CI/test environments).
#[cfg(windows)]
fn local_base() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            let home = std::env::var_os("USERPROFILE")?;
            Some(PathBuf::from(home).join("AppData").join("Local"))
        })
}

// Android is excluded: it uses the `TMPDIR` anchor (see `android_sandbox`) and would get a
// "function is never used" warning.
#[cfg(all(not(windows), not(target_os = "android"), not(target_family = "wasm")))]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Root of the iOS app container (`HOME` is the container root there, so the macOS
/// `Library/...` layout holds unchanged).
#[cfg(target_os = "ios")]
fn ios_container() -> Option<PathBuf> {
    home_dir()
}

/// Root of the Android app sandbox. `HOME` is not usable and `TMPDIR` alone is unreliable;
/// two sources are tried and **each is validated**: the parent of `TMPDIR` (shape
/// `<sandbox>/cache`), then `/data/user/<userId>/<pkg>` from `/proc/self/cmdline` and the uid.
#[cfg(target_os = "android")]
fn android_sandbox() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("TMPDIR")
        .as_deref()
        .and_then(sandbox_root_from_tmpdir)
    {
        if is_our_directory(&root) {
            return Some(root);
        }
    }
    android_package_sandbox()
}

/// `<sandbox>/cache` -> `<sandbox>`; `None` when the shape does not match (never use an
/// arbitrary `TMPDIR` as the root).
#[cfg(any(target_os = "android", test))]
fn sandbox_root_from_tmpdir(raw: &std::ffi::OsStr) -> Option<PathBuf> {
    let path = PathBuf::from(raw);
    // `has_root`, not `is_absolute`: the latter is false for `/data/...` on Windows, and
    // this function runs in host unit tests.
    if !path.has_root() {
        return None;
    }
    if path.file_name()? != std::ffi::OsStr::new("cache") {
        return None;
    }
    path.parent().map(std::path::Path::to_path_buf)
}

/// Package name from `/proc/self/cmdline`; the `:` suffix (`<pkg>:service`) is dropped
/// because the data directory is keyed by package name only.
#[cfg(any(target_os = "android", test))]
fn package_name_from_cmdline(raw: &[u8]) -> Option<String> {
    let first = raw.split(|byte| *byte == 0).next()?;
    let text = std::str::from_utf8(first).ok()?;
    let name = text.split(':').next()?.trim();
    // A package name looks like `com.example`; anything else (empty, no dot) gives None.
    if name.is_empty() || !name.contains('.') {
        return None;
    }
    Some(name.to_owned())
}

/// `/data/user/<userId>/<pkg>`: a sandbox root independent of any environment variable.
#[cfg(target_os = "android")]
fn android_package_sandbox() -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;

    let uid = std::fs::metadata("/proc/self").ok()?.uid();
    let name = std::fs::read("/proc/self/cmdline")
        .ok()
        .and_then(|raw| package_name_from_cmdline(&raw))?;
    // Android uid rule: uid = userId * 100000 + appId (so work profiles work too).
    let user_id = uid / 100_000;
    let candidate = PathBuf::from(format!("/data/user/{user_id}")).join(name);
    if is_our_directory(&candidate) {
        Some(candidate)
    } else {
        None
    }
}

/// The path exists, is a directory and belongs to this process's uid.
#[cfg(target_os = "android")]
fn is_our_directory(path: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    match std::fs::metadata("/proc/self") {
        Ok(own) => meta.uid() == own.uid(),
        // Do not veto when the owner of /proc/self is unreadable: one failed stat must not
        // kill the whole sandbox.
        Err(_) => true,
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn mobile_root() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        android_sandbox()
    }
    #[cfg(target_os = "ios")]
    {
        ios_container()
    }
}

#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "android", target_os = "ios"))
))]
fn xdg_base(variable: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .or_else(|| Some(home_dir()?.join(fallback)))
}

pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = crate::env_config::config_dir() {
        return Some(dir);
    }
    #[cfg(windows)]
    {
        Some(roaming_base()?.join(PRODUCT_DIR))
    }
    #[cfg(target_os = "macos")]
    {
        Some(
            home_dir()?
                .join("Library")
                .join("Application Support")
                .join(PRODUCT_DIR),
        )
    }
    #[cfg(target_os = "android")]
    {
        // `files/`: app-private, removed on uninstall, no permission needed (closest to
        // the desktop `APPDATA`).
        Some(mobile_root()?.join("files").join(PRODUCT_DIR))
    }
    #[cfg(target_os = "ios")]
    {
        Some(
            mobile_root()?
                .join("Library")
                .join("Application Support")
                .join(PRODUCT_DIR),
        )
    }
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "ios"))
    ))]
    {
        Some(xdg_base("XDG_CONFIG_HOME", ".config")?.join(PRODUCT_DIR))
    }
    // wasm32 has no per-user directories: the TS backend owns storage.
    #[cfg(target_family = "wasm")]
    {
        None
    }
}

/// Local data directory (PCM staging, captures, transfers, the plugin notepad ...). Never
/// the system temp directory: cleanup may delete it mid-session (see the docs page).
pub fn local_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        Some(local_base()?.join(PRODUCT_DIR))
    }
    #[cfg(target_os = "macos")]
    {
        Some(
            home_dir()?
                .join("Library")
                .join("Application Support")
                .join(PRODUCT_DIR),
        )
    }
    #[cfg(target_os = "android")]
    {
        Some(mobile_root()?.join("files").join(PRODUCT_DIR))
    }
    #[cfg(target_os = "ios")]
    {
        // Same home as `config_dir`: mobile has no "roaming".
        Some(
            mobile_root()?
                .join("Library")
                .join("Application Support")
                .join(PRODUCT_DIR),
        )
    }
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "ios"))
    ))]
    {
        Some(xdg_base("XDG_DATA_HOME", ".local/share")?.join(PRODUCT_DIR))
    }
    // wasm32 has no per-user directories: the TS backend owns storage.
    #[cfg(target_family = "wasm")]
    {
        None
    }
}

/// Cache directory (waveform peaks, whole-clip rendered PCM): derived data, safe to delete.
pub fn cache_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        Some(local_base()?.join(PRODUCT_DIR).join("cache"))
    }
    #[cfg(target_os = "macos")]
    {
        Some(home_dir()?.join("Library").join("Caches").join(PRODUCT_DIR))
    }
    #[cfg(target_os = "android")]
    {
        Some(mobile_root()?.join("cache").join(PRODUCT_DIR))
    }
    #[cfg(target_os = "ios")]
    {
        Some(
            mobile_root()?
                .join("Library")
                .join("Caches")
                .join(PRODUCT_DIR),
        )
    }
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "ios"))
    ))]
    {
        Some(xdg_base("XDG_CACHE_HOME", ".cache")?.join(PRODUCT_DIR))
    }
    // wasm32 has no per-user directories: the TS backend owns storage.
    #[cfg(target_family = "wasm")]
    {
        None
    }
}

/// Log directory: both hosts write into the **same directory**, each with its own file name.
pub fn log_dir() -> Option<PathBuf> {
    if let Some(dir) = crate::env_config::log_dir() {
        return Some(dir);
    }
    #[cfg(windows)]
    {
        Some(local_base()?.join(PRODUCT_DIR).join("logs"))
    }
    #[cfg(target_os = "macos")]
    {
        Some(home_dir()?.join("Library").join("Logs").join(PRODUCT_DIR))
    }
    #[cfg(target_os = "android")]
    {
        Some(mobile_root()?.join("files").join(PRODUCT_DIR).join("logs"))
    }
    #[cfg(target_os = "ios")]
    {
        Some(
            mobile_root()?
                .join("Library")
                .join("Logs")
                .join(PRODUCT_DIR),
        )
    }
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "ios"))
    ))]
    {
        Some(
            xdg_base("XDG_STATE_HOME", ".local/state")?
                .join(PRODUCT_DIR)
                .join("logs"),
        )
    }
    // wasm32 has no per-user directories: the TS backend owns storage.
    #[cfg(target_family = "wasm")]
    {
        None
    }
}

/// Candidate list of **shared** data roots, in priority order. The model library is a
/// read-only payload written by the installer and read by the app and every plugin; the
/// runtime picks the first complete library.
///
/// - Windows: `%PROGRAMDATA%\HiFiShifter` (merged installer).
/// - macOS: `/Library/Application Support/HiFiShifter` (unified pkg), plus a user-level
///   path for manual installs.
/// - Linux: `$XDG_DATA_HOME/HiFiShifter`, then `/usr/local/share/HiFiShifter` and
///   `/usr/share/HiFiShifter` (`install.sh --system` or distro packages).
pub fn shared_data_dirs() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        // PROGRAMDATA exists on a normal Windows; minimal test environments may lack the
        // environment block, so fall back to ProgramData on the system drive.
        let base = std::env::var_os("PROGRAMDATA")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("SystemDrive")
                    .map(|drive| PathBuf::from(drive).join("ProgramData"))
            })
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        vec![base.join(PRODUCT_DIR)]
    }
    #[cfg(target_os = "macos")]
    {
        let mut dirs = vec![PathBuf::from("/Library")
            .join("Application Support")
            .join(PRODUCT_DIR)];
        if let Some(home) = home_dir() {
            dirs.push(
                home.join("Library")
                    .join("Application Support")
                    .join(PRODUCT_DIR),
            );
        }
        dirs
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        // Mobile has no shared library: one process, models ship inside the sandbox.
        Vec::new()
    }
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "ios"))
    ))]
    {
        let mut dirs = Vec::new();
        if let Some(base) = xdg_base("XDG_DATA_HOME", ".local/share") {
            dirs.push(base.join(PRODUCT_DIR));
        }
        dirs.push(PathBuf::from("/usr/local/share").join(PRODUCT_DIR));
        dirs.push(PathBuf::from("/usr/share").join(PRODUCT_DIR));
        dirs
    }
    // wasm32 has no per-user directories: the TS backend owns storage.
    #[cfg(target_family = "wasm")]
    {
        Vec::new()
    }
}

/// Preferred **shared** data root, for callers needing one location; model resolution should
/// try [`shared_data_dirs`] one by one so user-level and system-level installs do not
/// shadow each other.
pub fn shared_data_dir() -> Option<PathBuf> {
    shared_data_dirs().into_iter().next()
}

/// A sub-directory of the local data directory; falls back to the system temp directory when
/// unresolvable (a session that runs beats a window that does not open).
pub fn local_data_subdir(name: &str) -> PathBuf {
    match local_data_dir() {
        Some(base) => base.join(name),
        None => std::env::temp_dir()
            .join(PRODUCT_DIR.to_lowercase())
            .join(name),
    }
}

pub fn shared_data_subdir(name: &str) -> Option<PathBuf> {
    Some(shared_data_dir()?.join(name))
}

/// An "old location -> new location" mapping. Migration (`app_paths_migrate`) and read-time
/// remapping of project paths (`project::resolve_source_paths_on_open`) MUST share the same
/// mapping, or old projects show missing material.
#[derive(Debug, Clone)]
pub struct LegacyRoot {
    pub from: PathBuf,
    pub to: PathBuf,
    /// Redirects of children inside the root (cache split: `hifishifter\waveform_peaks_cache`
    /// -> `HiFiShifter\cache\waveform_peaks_cache`).
    pub redirects: Vec<(String, PathBuf)>,
}

impl LegacyRoot {
    pub fn remap(&self, path: &Path) -> Option<PathBuf> {
        let rest = strip_prefix_ci(path, &self.from)?;
        let mut components = rest.components();
        if let Some(Component::Normal(first)) = components.next() {
            let first = first.to_string_lossy();
            for (name, dest) in &self.redirects {
                if component_name_eq(&first, name) {
                    return Some(components.fold(dest.clone(), |acc, part| acc.join(part)));
                }
            }
        }
        Some(self.to.join(rest))
    }
}

/// Roots of the historical layouts (the single source of truth for **migration** and
/// **read-time remapping**). Entries whose environment variable is missing are omitted.
pub fn legacy_roots() -> Vec<LegacyRoot> {
    // `unused_mut`: every push sits in a platform cfg block and mobile has no legacy layout.
    #[allow(unused_mut)]
    let mut roots: Vec<LegacyRoot> = Vec::new();

    #[cfg(windows)]
    {
        if let Some(roaming) = roaming_base() {
            if let Some(to) = config_dir() {
                roots.push(LegacyRoot {
                    from: roaming.join(LEGACY_IDENTIFIER).join(PRODUCT_DIR),
                    to,
                    redirects: Vec::new(),
                });
            }
        }
        if let Some(local) = local_base() {
            let legacy_local = local.join(LEGACY_IDENTIFIER);
            if let (Some(local_root), Some(cache_root)) = (local_data_dir(), cache_dir()) {
                roots.push(LegacyRoot {
                    from: legacy_local.join("hifishifter"),
                    to: local_root,
                    redirects: vec![
                        (
                            "waveform_peaks_cache".to_string(),
                            cache_root.join("waveform_peaks_cache"),
                        ),
                        ("render_cache".to_string(), cache_root.join("render_cache")),
                    ],
                });
            }
            if let (Some(log_root), Some(local_root)) = (log_dir(), local_data_dir()) {
                roots.push(LegacyRoot {
                    from: legacy_local.join("logs"),
                    to: log_root,
                    redirects: Vec::new(),
                });
                roots.push(LegacyRoot {
                    from: legacy_local.join("EBWebView"),
                    to: local_root.join("EBWebView"),
                    redirects: Vec::new(),
                });
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = home_dir() {
            if let Some(to) = config_dir() {
                roots.push(LegacyRoot {
                    from: home
                        .join("Library")
                        .join("Application Support")
                        .join(LEGACY_IDENTIFIER)
                        .join(PRODUCT_DIR),
                    to,
                    redirects: Vec::new(),
                });
            }
            if let Some(cache_to) = cache_dir() {
                roots.push(LegacyRoot {
                    from: home
                        .join("Library")
                        .join("Caches")
                        .join(LEGACY_IDENTIFIER)
                        .join(PRODUCT_DIR),
                    to: cache_to,
                    redirects: Vec::new(),
                });
            }
            if let Some(log_to) = log_dir() {
                roots.push(LegacyRoot {
                    from: home.join("Library").join("Logs").join(LEGACY_IDENTIFIER),
                    to: log_to,
                    redirects: Vec::new(),
                });
            }
        }
    }

    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "ios"))
    ))]
    {
        if let Some(to) = config_dir() {
            roots.push(LegacyRoot {
                from: xdg_base("XDG_CONFIG_HOME", ".config")
                    .unwrap_or_default()
                    .join(LEGACY_IDENTIFIER)
                    .join(PRODUCT_DIR),
                to,
                redirects: Vec::new(),
            });
        }
        if let (Some(local_to), Some(cache_to)) = (local_data_dir(), cache_dir()) {
            roots.push(LegacyRoot {
                from: xdg_base("XDG_CACHE_HOME", ".cache")
                    .unwrap_or_default()
                    .join(LEGACY_IDENTIFIER)
                    .join(PRODUCT_DIR),
                to: local_to,
                redirects: vec![
                    (
                        "waveform_peaks_cache".to_string(),
                        cache_to.join("waveform_peaks_cache"),
                    ),
                    ("render_cache".to_string(), cache_to.join("render_cache")),
                ],
            });
        }
        if let Some(log_to) = log_dir() {
            roots.push(LegacyRoot {
                from: xdg_base("XDG_DATA_HOME", ".local/share")
                    .unwrap_or_default()
                    .join(LEGACY_IDENTIFIER)
                    .join("logs"),
                to: log_to,
                redirects: Vec::new(),
            });
        }
    }

    roots
}

/// Maps a historical absolute path of the app-private directory to the current path
/// (read-time only, never written back):
/// - under an old root of `legacy_roots()` and the mapped file **exists**: the new path;
/// - old root hit but the file is missing at the new location: None (keep the original);
/// - no old root matches (the user's own material): None.
pub fn remap_legacy_app_path(path: &str) -> Option<PathBuf> {
    remap_with(&legacy_roots(), path)
}

/// The **pure** implementation of [`remap_legacy_app_path`]; the old roots are supplied by
/// the caller so tests need no process-level environment changes.
pub fn remap_with(roots: &[LegacyRoot], path: &str) -> Option<PathBuf> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let original = Path::new(trimmed);
    for root in roots {
        let Some(mapped) = root.remap(original) else {
            continue;
        };
        return if mapped.exists() { Some(mapped) } else { None };
    }
    None
}

/// Strips a prefix component by component; case-insensitive on Windows. Shared with
/// `media_paths::rebase_path` so both use the same comparison rule.
pub(crate) fn strip_prefix_ci(path: &Path, prefix: &Path) -> Option<PathBuf> {
    let mut path_components = path.components();
    for prefix_component in prefix.components() {
        let component = path_components.next()?;
        if !component_eq(component, prefix_component) {
            return None;
        }
    }
    Some(path_components.collect())
}

fn component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    #[cfg(windows)]
    {
        left.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn component_name_eq(left: &str, right: &str) -> bool {
    #[cfg(windows)]
    {
        left.eq_ignore_ascii_case(right)
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

#[cfg(test)]
mod tests;
