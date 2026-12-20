//! File browser view and folder import settings.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/settings/file_browser.md

use crate::config::defaults::{default_false_value, default_true_value};

/// File browser view options. Pass-through storage: fields mirror the frontend's
/// `fileBrowserViewOptions.ts` and validity is enforced there (see the docs page).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FileBrowserViewSettings {
    #[serde(default = "default_file_browser_density")]
    pub density: String,
    #[serde(default = "default_file_browser_sort_mode")]
    pub sort_mode: String,
    /// Descending order; default false (name ascending); the frontend sets true when switching
    /// to date/size (`DEFAULT_SORT_DESCENDING`).
    #[serde(default)]
    pub sort_descending: bool,
    #[serde(default = "default_true_value")]
    pub folders_first: bool,
    #[serde(default = "default_false_value")]
    pub show_hidden_files: bool,
    #[serde(default = "default_file_browser_details_column")]
    pub details_column: String,
    #[serde(default = "default_false_value")]
    pub show_path_hint: bool,
    #[serde(default = "default_false_value")]
    pub media_only: bool,
    #[serde(default = "default_true_value")]
    pub preview_on_click: bool,
    #[serde(default = "default_false_value")]
    pub preview_on_navigate: bool,
    #[serde(default = "default_true_value")]
    pub status_bar_visible: bool,
}

/// Folder import options; pass-through storage like `FileBrowserViewSettings` (frontend
/// `folderImportOptions.ts`, validated by `normalizeFolderImportOptions`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FolderImportSettings {
    /// Layout: `"across-time"` / `"across-tracks"` (default) / `"as-takes"`.
    #[serde(default = "default_folder_import_mode")]
    pub mode: String,
    #[serde(default = "default_false_value")]
    pub recursive: bool,
    #[serde(default = "default_true_value")]
    pub create_folder_tracks: bool,
}

fn default_folder_import_mode() -> String {
    // Matches the frontend `DEFAULT_FOLDER_IMPORT_OPTIONS.mode`: the only mode where
    // `createFolderTracks` takes effect.
    "across-tracks".to_string()
}

/// Hand-written `Default`, not derived: a derived one would disagree with the frontend
/// defaults (empty `mode`, `create_folder_tracks = false`).
impl Default for FolderImportSettings {
    fn default() -> Self {
        Self {
            mode: default_folder_import_mode(),
            recursive: false,
            create_folder_tracks: true,
        }
    }
}

fn default_file_browser_density() -> String {
    "compact".to_string()
}

fn default_file_browser_sort_mode() -> String {
    "name".to_string()
}

fn default_file_browser_details_column() -> String {
    "size".to_string()
}

impl Default for FileBrowserViewSettings {
    fn default() -> Self {
        Self {
            density: default_file_browser_density(),
            sort_mode: default_file_browser_sort_mode(),
            sort_descending: false,
            folders_first: true,
            show_hidden_files: false,
            details_column: default_file_browser_details_column(),
            show_path_hint: false,
            media_only: false,
            preview_on_click: true,
            preview_on_navigate: false,
            status_bar_visible: true,
        }
    }
}
