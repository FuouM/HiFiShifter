//! Directory layout of the mobile surface: where the user's material goes (copy on import).
//!
//! Design notes: docs/backend/src-tauri/platform/paths.md

use std::path::{Path, PathBuf};

use tauri::Manager;

/// Root of the user's material (landing spot of copy-on-import); `None` on desktop, which
/// references the original files.
pub fn media_root(app: &tauri::AppHandle) -> Option<PathBuf> {
    if !crate::platform::is_mobile() {
        return None;
    }
    let base = app.path().app_data_dir().ok()?;
    Some(base.join("media"))
}

/// Landing spot of exported output. Mobile must not use `document_dir` directly (Android
/// hides `Android/data`): Android uses [`super::native::export_dir`], iOS uses `Documents/`,
/// and `document_dir` is the fallback; see the design notes.
pub fn export_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if crate::platform::is_mobile() {
        if let Some(dir) = super::native::export_dir(app) {
            return Ok(dir);
        }
        let base = app
            .path()
            .document_dir()
            .or_else(|_| app.path().app_data_dir())
            .map_err(|error| format!("export dir unresolved: {error}"))?;
        return Ok(base.join("HiFiShifter"));
    }
    // Desktop has no default export directory (the user picks one); this is only a fixed
    // landing spot for fallback scenarios such as automatic backups.
    let base = hifishifter_kernel::app_paths::local_data_dir()
        .ok_or_else(|| "local data dir unresolved".to_string())?;
    Ok(base.join("exports"))
}

/// Project library landing spot (mobile), under [`export_dir`] (the only user-visible app
/// directory); save into the library and open from it.
pub fn projects_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = export_dir(app)?.join("projects");
    ensure_dir(&dir)?;
    Ok(dir)
}

/// The documents directory the user can see: [`export_dir`] on mobile (Android/media,
/// visible), the system documents directory on desktop (unchanged).
pub fn documents_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    if crate::platform::is_mobile() {
        return export_dir(app).ok();
    }
    app.path().document_dir().ok()
}

/// Documents directory from the environment, for when no app handle exists:
/// `%USERPROFILE%\Documents` on Windows, else `$HOME`.
pub fn documents_dir_from_env() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return Some(PathBuf::from(profile).join("Documents"));
        }
    }
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Creates the directory; a no-op when it already exists.
pub fn ensure_dir(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|error| format!("create {}: {error}", path.display()))
}

/// Classification target of imported files (two classes so the media panel stays clean).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportTarget {
    /// Audio / video material: goes into the workspace (`media/`), visible in the file browser.
    Media,
    /// Project / MIDI / text documents: go into `imports/`, not the media panel.
    #[default]
    Document,
}

/// Landing directory of imported files; `None` on desktop (no copy is made).
pub fn import_root(app: &tauri::AppHandle, target: ImportTarget) -> Option<PathBuf> {
    if !crate::platform::is_mobile() {
        return None;
    }
    let base = app.path().app_data_dir().ok()?;
    Some(match target {
        ImportTarget::Media => base.join("media"),
        ImportTarget::Document => base.join("imports"),
    })
}

/// Moves the picker's materialised file into the workspace and returns the adopted path.
///
/// `rename` first (zero copy on the same file system), copy only across file systems; the
/// original name is kept and collisions become `name (2).ext`.
pub fn adopt_import(source: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    ensure_dir(dest_dir)?;
    let stem = source
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("media");
    let extension = source.extension().and_then(|value| value.to_str());
    let mut candidate = dest_dir.join(source.file_name().unwrap_or_default());
    let mut index = 2u32;
    while candidate.exists() {
        let name = match extension {
            Some(extension) => format!("{stem} ({index}).{extension}"),
            None => format!("{stem} ({index})"),
        };
        candidate = dest_dir.join(name);
        index += 1;
        if index > 10_000 {
            return Err("import copy: too many name collisions".to_string());
        }
    }
    if std::fs::rename(source, &candidate).is_ok() {
        return Ok(candidate);
    }
    std::fs::copy(source, &candidate)
        .map_err(|error| format!("copy {}: {error}", source.display()))?;
    // The cache copy is useless now; failing to delete it is not an error.
    let _ = std::fs::remove_file(source);
    Ok(candidate)
}
