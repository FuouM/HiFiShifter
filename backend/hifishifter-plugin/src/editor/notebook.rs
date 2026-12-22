//! Plugin-side notebook persistence: note text plus attachment bytes (one global store per
//! machine; files `notes.md` and `assets.json`, written whole).
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/notebook.md

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use hifishifter_kernel::notebook_assets::{
    prune_unreferenced, read_image_file, referenced_asset_ids, sanitize_asset_id,
    sanitize_asset_mime, sanitize_export_file_name, sanitize_ext, NotebookAsset, NotebookAssetKind,
    NotebookAssetMap,
};

const MAX_ASSET_BYTES: usize = 32 * 1024 * 1024;

/// Length limit of the `data_base64` text (decodes to at most [`MAX_ASSET_BYTES`]); checked
/// before allocating.
const MAX_ASSET_BASE64_LEN: usize = MAX_ASSET_BYTES / 3 * 4 + 4;

const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::STANDARD;

/// Notebook store; the directory is passed in so tests can use a temp dir (see [`store`]).
pub(super) struct NotebookStore {
    dir: PathBuf,
}

impl NotebookStore {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn notes_path(&self) -> PathBuf {
        self.dir.join("notes.md")
    }

    fn assets_path(&self) -> PathBuf {
        self.dir.join("assets.json")
    }

    // ─────────────────────────── note text ───────────────────────────

    /// Reads the persisted note text; empty when missing or unreadable (the panel stays usable).
    pub(super) fn notes(&self) -> String {
        std::fs::read_to_string(self.notes_path()).unwrap_or_default()
    }

    pub(super) fn set_notes(&self, markdown: &str) -> Result<(), String> {
        let path = self.notes_path();
        let temp = path.with_extension("md.tmp");
        write_atomically(&temp, &path, markdown.as_bytes(), "notebook_notes")
    }

    // ─────────────────────────── attachment registry ───────────────────────────

    fn load_assets(&self) -> NotebookAssetMap {
        let Ok(text) = std::fs::read_to_string(self.assets_path()) else {
            return NotebookAssetMap::new();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    fn save_assets(&self, map: &NotebookAssetMap) -> Result<(), String> {
        let text =
            serde_json::to_string(map).map_err(|e| format!("notebook_assets_encode: {e}"))?;
        let path = self.assets_path();
        let temp = path.with_extension("json.tmp");
        write_atomically(&temp, &path, text.as_bytes(), "notebook_assets")
    }

    pub(super) fn stored_asset(&self, id: &str) -> Option<StoredAsset> {
        let asset = self.load_assets().get(id).cloned()?;
        let bytes = B64.decode(asset.data.as_bytes()).ok()?;
        Some(StoredAsset {
            bytes,
            ext: sanitize_ext(&asset.ext),
        })
    }

    pub(super) fn put_asset(
        &self,
        asset_id: &str,
        kind: &str,
        ext: &str,
        mime: Option<&str>,
        data_base64: &str,
        meta: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let id = sanitize_asset_id(asset_id)?;
        if data_base64.len() > MAX_ASSET_BASE64_LEN {
            return Err("notebook_asset_too_large".into());
        }
        let bytes = B64
            .decode(data_base64.as_bytes())
            .map_err(|e| format!("notebook_asset_base64_invalid: {e}"))?;
        if bytes.len() > MAX_ASSET_BYTES {
            return Err("notebook_asset_too_large".into());
        }
        // MIME is sanitized like the App (`sanitize_asset_mime`): it becomes the type segment of
        // `data:{mime};base64,...` on export and is frontend-controlled.
        let ext = sanitize_ext(ext);
        let mime = sanitize_asset_mime(mime.unwrap_or_default(), &ext);
        let mut map = self.load_assets();
        map.insert(
            id.clone(),
            NotebookAsset {
                kind: kind_of(kind),
                ext,
                mime,
                byte_len: bytes.len() as u64,
                created_at_ms: now_ms(),
                orphaned: false,
                meta: meta.unwrap_or(serde_json::Value::Null),
                data: data_base64.to_string(),
            },
        );
        self.save_assets(&map)?;
        Ok(serde_json::json!({"ok": true, "assetId": id, "byteLen": bytes.len()}))
    }

    pub(super) fn read_asset(&self, asset_id: &str) -> serde_json::Value {
        let Ok(id) = sanitize_asset_id(asset_id) else {
            return serde_json::json!({"ok": false, "error": "notebook_asset_id_invalid"});
        };
        match self.load_assets().get(&id) {
            Some(asset) if !asset.data.is_empty() => serde_json::json!({
                "ok": true,
                "mime": asset.mime,
                "base64": asset.data,
            }),
            _ => serde_json::json!({"ok": true, "missing": true}),
        }
    }

    pub(super) fn list_assets(&self) -> serde_json::Value {
        let assets = self
            .load_assets()
            .iter()
            .map(|(id, asset)| {
                serde_json::json!({
                    "id": id,
                    "kind": asset.kind,
                    "ext": asset.ext,
                    "mime": asset.mime,
                    "byteLen": asset.byte_len,
                    "createdAtMs": asset.created_at_ms,
                    "meta": asset.meta,
                    // Whether the entry really has bytes (false after manual edits): the frontend
                    // shows "attachment missing" instead of a broken image.
                    "hasData": !asset.data.is_empty(),
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({"ok": true, "assets": assets})
    }

    pub(super) fn remove_asset(&self, asset_id: &str) -> serde_json::Value {
        let Ok(id) = sanitize_asset_id(asset_id) else {
            return serde_json::json!({"ok": true, "removed": false});
        };
        let mut map = self.load_assets();
        let removed = map.remove(&id).is_some();
        if removed {
            if let Err(error) = self.save_assets(&map) {
                crate::log_line(&format!("[notebook] asset removal not persisted: {error}"));
            }
        }
        serde_json::json!({"ok": true, "removed": removed})
    }

    /// Removes orphan attachments by note references, always using the persisted text (single
    /// source of truth; a wrong deletion is irreversible).
    pub(super) fn prune_assets(&self) -> serde_json::Value {
        let markdown = self.notes();
        let keep = referenced_asset_ids(&markdown);
        let mut map = self.load_assets();
        let removed = prune_unreferenced(&mut map, &keep);
        if removed > 0 {
            if let Err(error) = self.save_assets(&map) {
                crate::log_line(&format!("[notebook] prune not persisted: {error}"));
            }
        }
        serde_json::json!({"ok": true, "removed": removed})
    }

    pub(super) fn asset_data_map(&self) -> BTreeMap<String, NotebookAsset> {
        self.load_assets()
    }
}

pub(super) struct StoredAsset {
    pub bytes: Vec<u8>,
    pub ext: String,
}

/// Export text: rewrites `hifi-asset://` references into embedded data URIs, so the output is one
/// self-contained file with no side directory.
///
/// Returns `(rewritten text, missing attachment ids)`: references without bytes stay as they are
/// and are reported, instead of silently producing broken images.
pub(super) fn render_export(content: &str, store: &NotebookStore) -> (String, Vec<String>) {
    let assets = store.asset_data_map();
    let mut out = content.to_string();
    let mut missing = Vec::new();
    // Replace back to front so earlier replacements do not invalidate later indices.
    for asset_ref in hifishifter_kernel::notebook_assets::scan_asset_refs(content)
        .into_iter()
        .rev()
    {
        let Some(asset) = assets.get(&asset_ref.id) else {
            missing.push(asset_ref.id.clone());
            continue;
        };
        if asset.data.is_empty() {
            missing.push(asset_ref.id.clone());
            continue;
        }
        // Same sanitizing as the App: a mime from an old project can be anything.
        let mime = sanitize_asset_mime(&asset.mime, &asset.ext);
        out.replace_range(
            asset_ref.start..asset_ref.end,
            &format!("data:{mime};base64,{}", asset.data),
        );
    }
    (out, missing)
}

pub(super) fn store() -> NotebookStore {
    NotebookStore::new(hifishifter_kernel::config_location::local_data_subdir(
        "plugin-notebook",
    ))
}

/// The two commands that need a system save dialog (export text, save attachment as). Not in
/// dispatch: the dialog needs an HWND held only by the UI thread, while the `commands.rs`
/// dispatch runs on the actor thread.
pub(super) fn export_with_dialog(
    window: crate::editor::gui::NativeWindow,
    command: &str,
    args: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    match command {
        "notebook_export_document" => {
            let ext = sanitize_ext(args["extension"].as_str().unwrap_or("md"));
            let content = args["content"].as_str().unwrap_or_default();
            let base = sanitize_export_file_name(
                args["suggestedName"].as_str().unwrap_or_default(),
                "untitled",
            );
            let Some(path) = super::browser_files::pick_save_path(
                window,
                &format!("{base}.{ext}"),
                // The user picks the format in the frontend (md / html); the type name follows
                // the extension so the dropdown shows "Markdown Document", not a wildcard.
                &hifishifter_kernel::file_types::notebook_document(&ext),
            )?
            else {
                return Ok(serde_json::json!({"ok": true, "canceled": true}));
            };
            // Reject a changed extension so no mislabeled file is produced.
            if extension_of(&path) != ext {
                return Ok(
                    serde_json::json!({"ok": false, "error": "notebook_export_extension_mismatch"}),
                );
            }
            let (rendered, missing) = render_export(content, &store());
            write_output(&path, rendered.as_bytes())?;
            Ok(serde_json::json!({
                "ok": true,
                "canceled": false,
                "path": path.display().to_string(),
                "missingAssets": missing,
            }))
        }
        "notebook_save_asset_as" => {
            let id = args["assetId"].as_str().unwrap_or_default();
            let Some(asset) = store().stored_asset(id) else {
                return Ok(serde_json::json!({"ok": false, "error": "notebook_asset_not_found"}));
            };
            // The name comes from the frontend (untrusted) and asset_id (possibly hand-edited);
            // run it through the sanitizer.
            let fallback = format!("{id}.{}", asset.ext);
            let suggested = args["suggestedName"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(&fallback);
            let name = sanitize_export_file_name(suggested, "asset");
            // The extension comes from the asset itself; build the file type entry dynamically.
            let Some(path) = super::browser_files::pick_save_path(
                window,
                &name,
                &hifishifter_kernel::file_types::FileType::asset(&asset.ext),
            )?
            else {
                return Ok(serde_json::json!({"ok": true, "canceled": true}));
            };
            write_output(&path, &asset.bytes)?;
            Ok(serde_json::json!({
                "ok": true,
                "canceled": false,
                "path": path.display().to_string(),
            }))
        }
        _ => Err(format!("unknown notebook dialog command: {command}")),
    }
}

fn write_output(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("notebook_export_mkdir_failed: {e}"))?;
        }
    }
    std::fs::write(path, bytes).map_err(|e| format!("notebook_export_write_failed: {e}"))
}

/// Writes a temp file then renames (no half file if killed mid-write).
fn write_atomically(temp: &Path, path: &Path, bytes: &[u8], tag: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{tag}_mkdir_failed: {e}"))?;
    }
    std::fs::write(temp, bytes).map_err(|e| format!("{tag}_write_failed: {e}"))?;
    std::fs::rename(temp, path).map_err(|e| format!("{tag}_commit_failed: {e}"))
}

// ─────────────────────────── other (stateless) ───────────────────────────

/// Reads a disk file as base64 (dropped images). The security gate (extension whitelist,
/// unraisable limit, is_file) is in the kernel `notebook_assets::read_image_file`, shared by App
/// and plugin; this wrapper only maps error codes to response JSON.
pub(super) fn read_file_base64(path: &str, max_bytes: Option<u64>) -> serde_json::Value {
    match read_image_file(path, max_bytes) {
        Ok(read) => serde_json::json!({
            "ok": true,
            "mime": read.mime,
            "ext": read.ext,
            "byteLen": read.bytes.len(),
            "base64": B64.encode(&read.bytes),
        }),
        Err(hifishifter_kernel::notebook_assets::ReadImageFileError::TooLarge { byte_len }) => {
            serde_json::json!({
                "ok": false,
                "error": "notebook_file_too_large",
                "byteLen": byte_len
            })
        }
        Err(error) => serde_json::json!({ "ok": false, "error": error.to_string() }),
    }
}

/// Reads the bitmap (CF_DIB) from the system clipboard.
pub(super) fn read_clipboard_image() -> serde_json::Value {
    match hifishifter_clipboard::system_clipboard::read_bitmap_dib() {
        Ok(Some(bitmap)) => serde_json::json!({
            "ok": true,
            "available": true,
            "width": bitmap.width,
            "height": bitmap.height,
            "bitsPerPixel": bitmap.bits_per_pixel,
            "base64": B64.encode(&bitmap.bytes),
        }),
        Ok(None) => serde_json::json!({"ok": true, "available": false}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    }
}

/// `seal_project_notes_history`: the standalone App closes its "merge typing into one undo step"
/// window with it. A no-op in the plugin: notes live in `session.project`, which is not part of
/// the plugin undo stack, so success is reported honestly.
pub(super) fn seal_notes_history() -> serde_json::Value {
    serde_json::json!({"ok": true})
}

// ─────────────────────────── small helpers ───────────────────────────

fn kind_of(raw: &str) -> NotebookAssetKind {
    match raw {
        "clip_payload" => NotebookAssetKind::ClipPayload,
        _ => NotebookAssetKind::Image,
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

// The extension to MIME mapping lives in the kernel `notebook_assets::sanitize_asset_mime`, and
// the export file name sanitizer in `notebook_assets::sanitize_export_file_name`, both shared with
// the App.

#[cfg(test)]
mod tests;
