//! File dialog facade: `rfd` on desktop, system picker + copy-on-import on mobile.
//!
//! Design notes: docs/backend/src-tauri/platform/dialog.md

use std::path::{Path, PathBuf};

use super::paths::ImportTarget;

/// A file dialog request. Fields are stored flat (no `rfd::FileDialog`, which does not
/// exist on mobile); desktop replays them into an `rfd::FileDialog` in `pick_*`.
#[derive(Default)]
pub struct FileDialog {
    title: Option<String>,
    directory: Option<PathBuf>,
    file_name: Option<String>,
    filters: Vec<(String, Vec<String>)>,
    /// Mobile import classification target (ignored on desktop).
    target: ImportTarget,
}

impl FileDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_filter(mut self, name: &str, extensions: &[&str]) -> Self {
        self.filters.push((
            name.to_string(),
            extensions.iter().map(|value| value.to_string()).collect(),
        ));
        self
    }

    pub fn set_directory(mut self, directory: impl AsRef<Path>) -> Self {
        self.directory = Some(directory.as_ref().to_path_buf());
        self
    }

    pub fn set_file_name(mut self, name: impl Into<String>) -> Self {
        self.file_name = Some(name.into());
        self
    }

    pub fn set_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Mobile: which directory class the import goes to. No-op on desktop (no copy).
    pub fn set_import_target(mut self, target: ImportTarget) -> Self {
        self.target = target;
        self
    }

    pub fn pick_file(self, app: &tauri::AppHandle) -> Option<PathBuf> {
        #[cfg(desktop)]
        let picked = {
            let _ = app;
            self.into_rfd().pick_file()
        };
        #[cfg(not(desktop))]
        let picked = self.pick_mobile(app, false).and_then(|mut paths| {
            if paths.is_empty() {
                None
            } else {
                Some(paths.remove(0))
            }
        });
        picked
    }

    pub fn pick_files(self, app: &tauri::AppHandle) -> Option<Vec<PathBuf>> {
        #[cfg(desktop)]
        let picked = {
            let _ = app;
            self.into_rfd().pick_files()
        };
        #[cfg(not(desktop))]
        let picked = self
            .pick_mobile(app, true)
            .filter(|paths| !paths.is_empty());
        picked
    }

    pub fn pick_folder(self, app: &tauri::AppHandle) -> Option<PathBuf> {
        #[cfg(desktop)]
        let picked = {
            let _ = app;
            self.into_rfd().pick_folder()
        };
        #[cfg(not(desktop))]
        let picked = {
            let _ = self;
            super::paths::export_dir(app).ok()
        };
        picked
    }

    pub fn save_file(self, app: &tauri::AppHandle) -> Option<PathBuf> {
        #[cfg(desktop)]
        let picked = {
            let _ = app;
            self.into_rfd().save_file()
        };
        #[cfg(not(desktop))]
        let picked = {
            // Mobile has no arbitrary writable directory; `export_dir` is the visible landing spot.
            let name = self
                .file_name
                .clone()
                .unwrap_or_else(|| "output".to_string());
            match super::paths::export_dir(app) {
                Ok(dir) => {
                    if let Err(error) = super::paths::ensure_dir(&dir) {
                        log::error!("[dialog] save_file: {error}");
                        return None;
                    }
                    Some(dir.join(name))
                }
                Err(error) => {
                    log::error!("[dialog] save_file: {error}");
                    None
                }
            }
        };
        picked
    }

    /// Mobile open flow: system picker, then adopt into the workspace.
    #[cfg(not(desktop))]
    fn pick_mobile(self, app: &tauri::AppHandle, multiple: bool) -> Option<Vec<PathBuf>> {
        let extensions: Vec<String> = self
            .filters
            .iter()
            .flat_map(|(_, extensions)| extensions.iter().cloned())
            .collect();
        let picked = match super::native::pick_files(app, &extensions, multiple) {
            Ok(paths) => paths,
            Err(error) => {
                log::error!("[dialog] the system file picker failed: {error}");
                return None;
            }
        };
        if picked.is_empty() {
            return None;
        }
        let Some(root) = super::paths::import_root(app, self.target) else {
            // No workspace (should not happen on mobile): fall back to the cache copy.
            log::warn!("[dialog] workspace unavailable; using the cache copy as-is");
            return Some(picked);
        };
        let mut adopted = Vec::with_capacity(picked.len());
        for source in picked {
            match super::paths::adopt_import(&source, &root) {
                Ok(path) => adopted.push(path),
                Err(error) => {
                    // One failed file must not take down the rest of the batch.
                    log::error!("[dialog] could not adopt {}: {error}", source.display());
                }
            }
        }
        Some(adopted)
    }

    #[cfg(desktop)]
    fn into_rfd(self) -> rfd::FileDialog {
        let mut dialog = rfd::FileDialog::new();
        for (name, extensions) in &self.filters {
            let refs: Vec<&str> = extensions.iter().map(String::as_str).collect();
            dialog = dialog.add_filter(name, &refs);
        }
        if let Some(directory) = &self.directory {
            dialog = dialog.set_directory(directory);
        }
        if let Some(name) = &self.file_name {
            dialog = dialog.set_file_name(name.clone());
        }
        if let Some(title) = &self.title {
            dialog = dialog.set_title(title.clone());
        }
        dialog
    }
}

/// Default landing spot of mobile exports: [`super::paths::export_dir`] (see the design notes).
pub fn default_export_path(app: &tauri::AppHandle, file_name: &str) -> Result<PathBuf, String> {
    let dir = super::paths::export_dir(app)?;
    super::paths::ensure_dir(&dir)?;
    Ok(dir.join(file_name))
}

/// Hands a finished output to the location the user picked (mobile: SAF create document).
///
/// Write first, copy after: exports write by path and the copy happens only after success.
/// Returns `Ok(None)` on desktop, which already has a save dialog.
pub fn save_output_to_location(
    app: &tauri::AppHandle,
    source: &Path,
    file_name: Option<&str>,
) -> Result<Option<String>, String> {
    #[cfg(desktop)]
    {
        let _ = (app, source, file_name);
        Ok(None)
    }
    #[cfg(not(desktop))]
    {
        if !crate::platform::is_mobile() {
            return Ok(None);
        }
        let name = file_name
            .map(str::to_string)
            .or_else(|| {
                source
                    .file_name()
                    .map(|value| value.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "output".to_string());
        super::native::save_to_location(app, source, &name, mime_type_for(&name))
    }
}

/// Guesses the MIME type from the extension (a hint for the SAF target document suffix).
#[cfg(not(desktop))]
fn mime_type_for(file_name: &str) -> &'static str {
    let extension = Path::new(file_name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    // The same table decides which files are selectable in the picker (see `platform::mime`).
    super::mime::for_extension(extension).unwrap_or("application/octet-stream")
}
