// File dialog command implementations.
//
// Design notes: docs/backend/src-tauri/commands/dialogs.md

use std::path::PathBuf;

use crate::platform::dialog::FileDialog;
use crate::platform::paths::ImportTarget;

const MEDIA_DIALOG_EXTENSIONS: &[&str] = &[
    "wav", "flac", "mp3", "ogg", "oga", "opus", "aac", "m4a", "aif", "aiff", "wma", "ac3", "eac3",
    "ape", "wv", "mp2", "mpa", "dts", "amr", "mp4", "m4v", "mov", "mkv", "webm", "avi", "flv",
    "wmv", "ts", "mts", "m2ts", "vob", "mpg", "mpeg", "3gp", "3g2", "ogv", "rm", "rmvb",
];

/// The "user canceled" result.
fn canceled() -> serde_json::Value {
    serde_json::json!({ "ok": true, "canceled": true })
}

fn picked(path: PathBuf) -> serde_json::Value {
    serde_json::json!({ "ok": true, "canceled": false, "path": path.display().to_string() })
}

pub(super) fn open_audio_dialog(app: &tauri::AppHandle) -> serde_json::Value {
    let picked_path = FileDialog::new()
        .add_filter("Media Files", MEDIA_DIALOG_EXTENSIONS)
        // Mobile: the picked media is adopted into the workspace (`media/`) so the file
        // browser can see it.
        .set_import_target(ImportTarget::Media)
        .pick_file(app);

    match picked_path {
        None => canceled(),
        Some(path) => picked(path),
    }
}

/// Pick a replacement for one missing file of the "source files changed" window.
///
/// The dialog title and preset file name tell the user which file is being replaced, and
/// browsing starts in the original path's directory where possible.
pub(super) fn open_audio_dialog_for_source(
    app: &tauri::AppHandle,
    source_path: String,
    dialog_title: String,
) -> serde_json::Value {
    use std::path::Path;

    let source_path_trimmed = source_path.trim();
    let source = Path::new(source_path_trimmed);

    let mut dialog = FileDialog::new()
        .add_filter("Media Files", MEDIA_DIALOG_EXTENSIONS)
        .set_import_target(ImportTarget::Media);
    if let Some(parent) = source.parent() {
        if parent.is_dir() {
            dialog = dialog.set_directory(parent);
        }
    }
    if let Some(file_name) = source.file_name() {
        dialog = dialog.set_file_name(file_name.to_string_lossy().to_string());
    }
    let title = dialog_title.trim();
    if !title.is_empty() {
        dialog = dialog.set_title(title);
    }

    match dialog.pick_file(app) {
        None => canceled(),
        Some(path) => picked(path),
    }
}

pub(super) fn open_audio_dialog_multi(app: &tauri::AppHandle) -> serde_json::Value {
    let picked_paths = FileDialog::new()
        .add_filter("Media Files", MEDIA_DIALOG_EXTENSIONS)
        .set_import_target(ImportTarget::Media)
        .pick_files(app);

    match picked_paths {
        None => canceled(),
        Some(paths) => {
            let path_list: Vec<String> = paths
                .into_iter()
                .map(|path| path.display().to_string())
                .collect();
            serde_json::json!({ "ok": true, "canceled": false, "paths": path_list })
        }
    }
}

/// Choose the export target. Desktop and mobile share one code path: `save_file` shows the
/// `rfd` save box on desktop and returns a fixed path under
/// [`crate::platform::paths::export_dir`] on mobile; the facade absorbs the difference.
pub(super) fn pick_output_path(app: &tauri::AppHandle) -> serde_json::Value {
    let picked_path = FileDialog::new()
        .add_filter("WAV", &["wav"])
        .set_file_name("output.wav")
        .save_file(app);

    match picked_path {
        None => canceled(),
        Some(path) => picked(path),
    }
}

/// Choose a directory. On mobile this returns the workspace root (media already lives in the
/// workspace, so "pick a directory" really means "where the file browser starts").
pub(super) fn pick_directory(app: &tauri::AppHandle) -> serde_json::Value {
    if crate::platform::is_mobile() {
        return match crate::platform::paths::media_root(app) {
            Some(root) => {
                if let Err(error) = crate::platform::paths::ensure_dir(&root) {
                    return serde_json::json!({ "ok": false, "canceled": false, "error": error });
                }
                picked(root)
            }
            None => serde_json::json!({
                "ok": false,
                "canceled": false,
                "error": "workspace root unavailable on this surface",
            }),
        };
    }

    match FileDialog::new().pick_folder(app) {
        None => canceled(),
        Some(path) => picked(path),
    }
}

pub(super) fn pick_midi_output_path(app: &tauri::AppHandle) -> serde_json::Value {
    let file_type = &hifishifter_kernel::file_types::MIDI;

    let picked_path = FileDialog::new()
        .add_filter(file_type.name(), &file_type.extension_refs())
        .set_file_name("export.mid")
        .save_file(app);

    match picked_path {
        None => canceled(),
        Some(path) => picked(path),
    }
}

pub(super) fn open_midi_dialog(app: &tauri::AppHandle) -> serde_json::Value {
    let file_type = &hifishifter_kernel::file_types::MIDI;
    let picked_path = FileDialog::new()
        .add_filter(file_type.name(), &file_type.extension_refs())
        .set_import_target(ImportTarget::Document)
        .pick_file(app);

    match picked_path {
        None => canceled(),
        Some(path) => picked(path),
    }
}

/// Open the system file picker and return the chosen file **as bytes** (mobile replacement
/// for `<input type="file">`). The size is capped: the whole file travels as one base64 IPC
/// string. See docs/backend/src-tauri/commands/dialogs.md.
pub(super) fn pick_files_bytes(
    app: &tauri::AppHandle,
    extensions: Vec<String>,
    multiple: bool,
    max_bytes: u64,
) -> serde_json::Value {
    use base64::Engine as _;

    let picked = match crate::platform::native::pick_files(app, &extensions, multiple) {
        Ok(paths) => paths,
        Err(error) => return serde_json::json!({ "ok": false, "canceled": false, "error": error }),
    };
    if picked.is_empty() {
        return serde_json::json!({ "ok": true, "canceled": true, "files": [] });
    }

    let mut files = Vec::with_capacity(picked.len());
    for path in picked {
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                return serde_json::json!({
                    "ok": false,
                    "canceled": false,
                    "error": format!("cannot read {}: {error}", path.display()),
                })
            }
        };
        if metadata.len() > max_bytes {
            return serde_json::json!({
                "ok": false,
                "canceled": false,
                "error": format!(
                    "the selected file is too large ({} bytes, limit {max_bytes})",
                    metadata.len()
                ),
            });
        }
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                return serde_json::json!({
                    "ok": false,
                    "canceled": false,
                    "error": format!("cannot read {}: {error}", path.display()),
                })
            }
        };
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| "import".to_string());
        files.push(serde_json::json!({
            "name": name,
            "base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
        }));
        // The temporary copy in the cache is already in memory; reclaim it now.
        let _ = std::fs::remove_file(&path);
    }
    serde_json::json!({ "ok": true, "canceled": false, "files": files })
}

/// Hand an already written artifact to the user-chosen location (mobile SAF create-document).
/// Separate from the export flow; on desktop it returns `ok: true, skipped: true`. See
/// docs/backend/src-tauri/commands/dialogs.md.
pub(super) fn save_output_to_location(app: &tauri::AppHandle, path: String) -> serde_json::Value {
    let source = PathBuf::from(path.trim());
    if !source.is_file() {
        return serde_json::json!({ "ok": false, "error": "the file no longer exists" });
    }
    match crate::platform::dialog::save_output_to_location(app, &source, None) {
        Ok(Some(name)) => serde_json::json!({ "ok": true, "canceled": false, "name": name }),
        Ok(None) => {
            if crate::platform::is_mobile() {
                serde_json::json!({ "ok": true, "canceled": true })
            } else {
                serde_json::json!({ "ok": true, "canceled": false, "skipped": true })
            }
        }
        Err(error) => serde_json::json!({ "ok": false, "canceled": false, "error": error }),
    }
}
