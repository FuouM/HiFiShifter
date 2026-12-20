//! Generic "export JSON": native save dialog, file write, reveal in the file manager.
//!
//! Design notes: docs/backend/src-tauri/commands/json_export.md

/// Show the native save dialog and write the frontend-serialized JSON to the chosen path.
///
/// Returns `{ ok: true, canceled: true }` (user canceled), `{ ok: true, path }` (success)
/// or `{ ok: false, error }` (failure); the frontend only checks `ok` / `canceled`.
///
/// @param json JSON text serialized by the frontend.
/// @param default_file_name Default file name of the save dialog (with extension).
/// @param title Save dialog title.
/// @param log_tag Log prefix (e.g. `layout` / `theme`) to tell sources apart.
pub(super) fn export_json_file(
    app: &tauri::AppHandle,
    json: String,
    default_file_name: &str,
    title: &str,
    log_tag: &str,
) -> serde_json::Value {
    let file_type = &hifishifter_kernel::file_types::HIFISHIFTER_JSON;
    let Some(path) = crate::platform::dialog::FileDialog::new()
        .set_title(title)
        .add_filter(file_type.name(), &file_type.extension_refs())
        .set_file_name(default_file_name)
        .save_file(app)
    else {
        return serde_json::json!({ "ok": true, "canceled": true });
    };

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                return serde_json::json!({
                    "ok": false,
                    "error": format!("create directory failed: {error}")
                });
            }
        }
    }

    if let Err(error) = std::fs::write(&path, json.as_bytes()) {
        log::error!("[{log_tag}] export failed: {error}");
        return serde_json::json!({ "ok": false, "error": format!("write failed: {error}") });
    }

    // Reveal the exported file; failure does not affect the export result.
    if let Err(error) = tauri_plugin_opener::reveal_item_in_dir(&path) {
        log::warn!("[{log_tag}] could not reveal the exported file: {error}");
    }
    log::info!("[{log_tag}] export finished: {}", path.display());
    serde_json::json!({ "ok": true, "path": path.display().to_string() })
}
