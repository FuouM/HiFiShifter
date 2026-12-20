//! Output delivery facade: locate files in the file manager, or announce where they are.
//!
//! Design notes: docs/backend/src-tauri/platform/share.md

use std::path::PathBuf;

use tauri_plugin_opener::OpenerExt;

/// Reveals a batch of paths in the system file manager: existing files are multi-select
/// highlighted, and when all are directories the first one is opened. Missing paths are
/// filtered first because one missing path fails the whole reveal; see the design notes.
pub fn reveal_or_announce(
    app: &tauri::AppHandle,
    paths: Vec<String>,
    empty_error: &str,
) -> serde_json::Value {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        if path.is_file() {
            files.push(path);
        } else if path.is_dir() {
            dirs.push(path);
        }
    }

    // ── Mobile: only announce the location ───────────────────────────────
    if crate::platform::is_mobile() {
        let anchor = files.first().or_else(|| dirs.first());
        return match anchor {
            Some(path) => {
                let dir = if path.is_dir() {
                    path.clone()
                } else {
                    path.parent()
                        .map(std::path::Path::to_path_buf)
                        .unwrap_or_else(|| path.clone())
                };
                log::info!("[share] delivered to {}", path.display());
                serde_json::json!({
                    "ok": true,
                    "count": files.len(),
                    "path": path.to_string_lossy(),
                    "directory": dir.to_string_lossy(),
                    // `announced`: not highlighted in a file manager, only told the location.
                    "announced": true,
                })
            }
            None => serde_json::json!({ "ok": false, "error": empty_error }),
        };
    }

    // ── Desktop: unchanged behaviour ─────────────────────────────────────
    if !files.is_empty() {
        return match app.opener().reveal_items_in_dir(files.iter()) {
            Ok(()) => serde_json::json!({ "ok": true, "count": files.len() }),
            Err(error) => {
                // Multi-select failed (some file managers lack it): open the first file's folder.
                if let Some(parent) = files[0].parent() {
                    let _ = app
                        .opener()
                        .open_path(parent.to_string_lossy(), None::<&str>);
                }
                serde_json::json!({
                    "ok": false,
                    "error": format!("reveal files failed: {error}"),
                })
            }
        };
    }

    if let Some(dir) = dirs.first() {
        return match app.opener().open_path(dir.to_string_lossy(), None::<&str>) {
            Ok(()) => serde_json::json!({ "ok": true, "path": dir.to_string_lossy() }),
            Err(error) => serde_json::json!({
                "ok": false,
                "error": format!("open folder failed: {error}"),
            }),
        };
    }

    serde_json::json!({ "ok": false, "error": empty_error })
}
