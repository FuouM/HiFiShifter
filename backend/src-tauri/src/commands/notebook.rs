//! Notebook backend: attachment registry, clipboard payload staging, document export.
//!
//! Design notes (including the stable error codes): docs/backend/src-tauri/commands/notebook.md

use crate::project_fragment::{ProjectFragment, ProjectFragmentKind};
use crate::state::AppState;
use base64::Engine as _;
use hifishifter_kernel::error_code::ErrorCode;
use hifishifter_kernel::notebook_assets::{
    self, scan_asset_refs, NotebookAsset, NotebookAssetKind, NotebookAssetMap,
};
use hifishifter_kernel::sync::MutexExt;
use serde_json::json;
use std::path::Path;
use tauri::State;

const B64: base64::engine::general_purpose::GeneralPurpose =
    base64::engine::general_purpose::STANDARD;

// The extension allow-list and server-side hard cap of `read_file_base64` live in the kernel
// (`notebook_assets::READABLE_IMAGE_EXTS` / `READ_FILE_MAX_BYTES`, shared with the plugin).

/// Byte cap of one attachment after decoding. Attachments are embedded as base64 in the project
/// file and cannot be slimmed afterwards (add-only within a session), so the cap must reject
/// before writing.
const MAX_ASSET_BYTES: usize = 32 * 1024 * 1024;

/// Length cap of the `data_base64` text (decodes to at most [`MAX_ASSET_BYTES`]). Check the
/// length before decoding: decoding allocates 3/4 of the input at once.
const MAX_ASSET_BASE64_LEN: usize = MAX_ASSET_BYTES / 3 * 4 + 4;

fn b64_encode(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

fn b64_decode(value: &str) -> Result<Vec<u8>, String> {
    B64.decode(value.trim())
        .map_err(|e| format!("notebook_bad_base64: {e}"))
}

/// MIME fallback by extension (the frontend normally passes one explicitly).
fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "hsf" => "application/x-hifishifter-fragment",
        _ => "application/octet-stream",
    }
}

fn kind_from_str(value: &str) -> NotebookAssetKind {
    match value {
        "clip_payload" | "clipPayload" | "clip" => NotebookAssetKind::ClipPayload,
        _ => NotebookAssetKind::Image,
    }
}

// ─── attachments ──────────────────────────────────────────────────────────────

pub(super) fn put_asset(
    state: State<'_, AppState>,
    asset_id: String,
    kind: String,
    ext: String,
    mime: Option<String>,
    data_base64: String,
    meta: Option<serde_json::Value>,
) -> serde_json::Value {
    let id = match notebook_assets::sanitize_asset_id(&asset_id) {
        Ok(id) => id,
        Err(error) => return json!({ "ok": false, "error": error }),
    };
    // Length first: see `MAX_ASSET_BASE64_LEN` (gate before allocation).
    if data_base64.len() > MAX_ASSET_BASE64_LEN {
        return json!({
            "ok": false,
            "error": ErrorCode::NotebookAssetTooLarge.code(),
            "byteLen": data_base64.len() / 4 * 3,
        });
    }
    // Then decode to validate: reject here rather than write bad base64 into the project file,
    // where it would plague every later save/load.
    let byte_len = match b64_decode(&data_base64) {
        Ok(bytes) => bytes.len(),
        Err(error) => return json!({ "ok": false, "error": error }),
    };
    // The size cap is enforced server-side: the frontend pre-check is only a UX nicety, not a
    // security boundary.
    if byte_len > MAX_ASSET_BYTES {
        return json!({ "ok": false, "error": ErrorCode::NotebookAssetTooLarge.code(), "byteLen": byte_len });
    }
    let ext = notebook_assets::sanitize_ext(&ext);
    // MIME is sanitized in the kernel (`sanitize_asset_mime`): it is the type segment of
    // `data:{mime};base64,...` in exports and frontend-controlled, so it cannot be stored as is.
    let mime = notebook_assets::sanitize_asset_mime(mime.as_deref().unwrap_or_default(), &ext);

    let asset = NotebookAsset {
        kind: kind_from_str(&kind),
        ext,
        mime,
        byte_len: byte_len as u64,
        created_at_ms: crate::state::now_unix_ms(),
        orphaned: false,
        meta: meta.unwrap_or(serde_json::Value::Null),
        data: data_base64,
    };
    {
        let mut p = state.project.lock_or_recover();
        p.notebook_assets.insert(id.clone(), asset);
        // Attachments are project content (the body references them): mark dirty.
        p.dirty = true;
    }

    json!({ "ok": true, "assetId": id, "byteLen": byte_len })
}

pub(super) fn read_asset(state: State<'_, AppState>, asset_id: String) -> serde_json::Value {
    let asset = {
        let p = state.project.lock_or_recover();
        p.notebook_assets.get(&asset_id).cloned()
    };
    let Some(asset) = asset else {
        return json!({ "ok": false, "error": ErrorCode::NotebookAssetNotFound.code(), "missing": true });
    };
    if asset.data.is_empty() {
        // Registered but empty (e.g. project hand-edited): treat as a missing attachment.
        return json!({ "ok": false, "error": ErrorCode::NotebookAssetEmpty.code(), "missing": true });
    }
    json!({
        "ok": true,
        "mime": asset.mime,
        "byteLen": asset.byte_len,
        "base64": asset.data,
    })
}

pub(super) fn list_assets(state: State<'_, AppState>) -> serde_json::Value {
    let assets = state.notebook_assets_snapshot();
    let entries: Vec<serde_json::Value> = assets
        .iter()
        .map(|(id, asset)| {
            json!({
                "id": id,
                "kind": match asset.kind {
                    NotebookAssetKind::Image => "image",
                    NotebookAssetKind::ClipPayload => "clip_payload",
                },
                "ext": asset.ext,
                "mime": asset.mime,
                "byteLen": asset.byte_len,
                "createdAtMs": asset.created_at_ms,
                "meta": asset.meta,
                // False when registered but empty (e.g. project hand-edited).
                "hasData": !asset.data.is_empty(),
            })
        })
        .collect();
    json!({ "ok": true, "assets": entries })
}

/// Mark an attachment for cleanup. Only marks, never deletes bytes (undo/redo may restore the
/// reference); real cleanup happens at save time (`prune_assets`).
pub(super) fn remove_asset(state: State<'_, AppState>, asset_id: String) -> serde_json::Value {
    let mut p = state.project.lock_or_recover();
    match p.notebook_assets.get_mut(&asset_id) {
        Some(asset) => {
            asset.orphaned = true;
            p.dirty = true;
            json!({ "ok": true, "removed": true })
        }
        None => json!({ "ok": true, "removed": false }),
    }
}

/// Remove orphan attachments by body references (called before saving).
pub(super) fn prune_assets(state: State<'_, AppState>) -> serde_json::Value {
    let removed = state.prune_notebook_assets();
    json!({ "ok": true, "removed": removed })
}

/// Read an image file from disk as base64 (dropped images; audio import has its own command).
///
/// This is an IPC-reachable disk read, so three server-side guards are all required (extension
/// allow-list, non-negotiable size cap, is_file); they live in the shared implementation
/// `notebook_assets::read_image_file`, and a missing one would be an arbitrary file read. This
/// wrapper only maps error codes to response JSON; the caller runs it in `spawn_blocking`.
pub(super) fn read_file_base64(path: String, max_bytes: Option<u64>) -> serde_json::Value {
    match notebook_assets::read_image_file(&path, max_bytes) {
        Ok(read) => json!({
            "ok": true,
            "mime": read.mime,
            "ext": read.ext,
            "byteLen": read.bytes.len(),
            "base64": b64_encode(&read.bytes),
        }),
        Err(notebook_assets::ReadImageFileError::TooLarge { byte_len }) => {
            json!({ "ok": false, "error": ErrorCode::NotebookFileTooLarge.code(), "byteLen": byte_len })
        }
        Err(error) => json!({ "ok": false, "error": error.to_string() }),
    }
}

// ─── clipboard payload ────────────────────────────────────────────────────────

fn fragment_preview(fragment: &ProjectFragment) -> (serde_json::Value, f64) {
    let mut rows = Vec::new();
    let mut end_sec = 0.0f64;
    for clip in &fragment.timeline.clips {
        let track_name = fragment
            .timeline
            .tracks
            .iter()
            .find(|t| t.id == clip.track_id)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        end_sec = end_sec.max(clip.start_sec + clip.length_sec);
        rows.push(json!({
            "trackId": clip.track_id,
            "trackName": track_name,
            "name": clip.name,
            "startSec": clip.start_sec,
            "lengthSec": clip.length_sec,
        }));
    }
    (json!(rows), end_sec)
}

/// Summary of a parameter-line payload: parameter name, total frames and a downsampled curve
/// (for the staging block's mini curve).
fn param_preview(value: &serde_json::Value) -> serde_json::Value {
    let param = value
        .get("param")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let frame_period_ms = value
        .get("frame_period_ms")
        .or_else(|| value.get("framePeriodMs"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    // v2 has segments, v1 a single values run: both must be drawable.
    let mut total_frames = 0usize;
    let mut collected: Vec<f64> = Vec::new();
    let segments: Vec<&serde_json::Value> = match value.get("segments").and_then(|v| v.as_array()) {
        Some(list) => list.iter().collect(),
        None => value.get("values").map(|_| vec![value]).unwrap_or_default(),
    };
    for segment in segments {
        if let Some(values) = segment.get("values").and_then(|v| v.as_array()) {
            total_frames += values.len();
            for v in values {
                collected.push(v.as_f64().unwrap_or(0.0));
            }
        }
    }
    // Downsample to at most 200 points: the mini curve needs no full precision, and a payload
    // can have tens of thousands of frames (hundreds of KB over IPC otherwise).
    const MAX_POINTS: usize = 200;
    let step = (collected.len() / MAX_POINTS).max(1);
    let sparkline: Vec<f64> = collected.iter().step_by(step).copied().collect();

    json!({
        "param": param,
        "framePeriodMs": frame_period_ms,
        "frameCount": total_frames,
        "sparkline": sparkline,
    })
}

/// Read the HiFiShifter payload from the system clipboard (timeline clips and parameter lines).
/// Needed because `read_system_clipboard_object` only reads UTF-8 while timeline clips are
/// MessagePack.
pub(super) fn read_clipboard_payload() -> serde_json::Value {
    let bytes = match hifishifter_clipboard::system_clipboard::read_bytes() {
        Ok(Some(bytes)) if !bytes.is_empty() => bytes,
        Ok(_) => return json!({ "ok": true, "available": false }),
        Err(error) => return json!({ "ok": false, "error": error }),
    };

    if let Ok(fragment) = ProjectFragment::decode(&bytes) {
        let (preview, duration_sec) = fragment_preview(&fragment);
        let kind = match fragment.kind {
            ProjectFragmentKind::Clips => "clips",
            ProjectFragmentKind::Tracks => "tracks",
            ProjectFragmentKind::Project => "project",
        };
        let summary = json!({
            "clipKind": kind,
            "clipCount": fragment.timeline.clips.len(),
            "trackCount": fragment.timeline.tracks.len(),
            "sourceProject": fragment.source_project_name,
            "durationSec": duration_sec,
            "preview": preview,
        });
        return json!({
            "ok": true,
            "available": true,
            "kind": kind,
            "encoding": "fragment",
            "ext": "hsf",
            "mime": mime_for_ext("hsf"),
            "byteLen": bytes.len(),
            "base64": b64_encode(&bytes),
            "summary": summary,
        });
    }

    if let Some(value) = super::timeline_clipboard::param_payload_value(&bytes) {
        let preview = param_preview(&value);
        let summary = json!({
            "clipKind": "param",
            "clipCount": 0,
            "trackCount": 0,
            "sourceProject": serde_json::Value::Null,
            "durationSec": 0.0,
            "preview": [],
            "param": preview,
        });
        return json!({
            "ok": true,
            "available": true,
            "kind": "param",
            "encoding": "param",
            "ext": "hsp",
            "mime": "application/json",
            "byteLen": bytes.len(),
            "base64": b64_encode(&bytes),
            "summary": summary,
        });
    }

    json!({ "ok": true, "available": false })
}

/// Write the staged payload bytes back to the system clipboard unchanged. Uses the byte channel
/// (`write_system_clipboard_object` only writes UTF-8) and refreshes the clipboard cache so the
/// `clipboard_kind` fast path reflects the new content at once.
pub(super) fn write_clipboard_payload(
    payload_base64: String,
    text_summary: Option<String>,
) -> serde_json::Value {
    let bytes = match b64_decode(&payload_base64) {
        Ok(bytes) => bytes,
        Err(error) => return json!({ "ok": false, "error": error }),
    };
    let summary = text_summary
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "HiFiShifter data restored. Paste in HiFiShifter.".to_string());
    match hifishifter_clipboard::system_clipboard::write_bytes(&bytes, &summary) {
        Ok(()) => {
            if let Some(seq) = hifishifter_clipboard::system_clipboard::clipboard_seq_num() {
                let (kind, clip_count, track_count, source_project) =
                    if let Ok(fragment) = ProjectFragment::decode(&bytes) {
                        (
                            Some(match fragment.kind {
                                ProjectFragmentKind::Clips => "clips".to_string(),
                                ProjectFragmentKind::Tracks => "tracks".to_string(),
                                ProjectFragmentKind::Project => "project".to_string(),
                            }),
                            fragment.timeline.clips.len() as u64,
                            fragment.timeline.tracks.len() as u64,
                            Some(fragment.source_project_name.clone()),
                        )
                    } else if super::timeline_clipboard::param_payload_value(&bytes).is_some() {
                        (Some("param".to_string()), 0, 0, None)
                    } else {
                        (None, 0, 0, None)
                    };
                hifishifter_clipboard::system_clipboard::write_clipboard_cache(
                    hifishifter_clipboard::system_clipboard::ClipboardCacheEntry {
                        seq,
                        hifi_kind: kind,
                        hifi_clip_count: clip_count,
                        hifi_track_count: track_count,
                        hifi_source_project: source_project,
                        reaper_available:
                            hifishifter_clipboard::system_clipboard::has_reaper_format(),
                    },
                );
            }
            json!({ "ok": true })
        }
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

/// Read the bitmap (CF_DIB) from the system clipboard; the frontend wraps it as BMP and uses
/// the common image pipeline.
pub(super) fn read_clipboard_image() -> serde_json::Value {
    match hifishifter_clipboard::system_clipboard::read_bitmap_dib() {
        Ok(Some(bitmap)) => json!({
            "ok": true,
            "available": true,
            "width": bitmap.width,
            "height": bitmap.height,
            "bitsPerPixel": bitmap.bits_per_pixel,
            "base64": b64_encode(&bitmap.bytes),
        }),
        Ok(None) => json!({ "ok": true, "available": false }),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

// ─── undo sections ────────────────────────────────────────────────────────────

pub(super) fn seal_notes_history(state: State<'_, AppState>) -> serde_json::Value {
    state.seal_notes_history();
    json!({ "ok": true })
}

// ─── export ───────────────────────────────────────────────────────────────────

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Export the body: rewrite `hifi-asset://` references as embedded data URIs. The output is a
/// **single self-contained file** with no side directory, like the project storage model.
pub(super) fn export_document(
    app: &tauri::AppHandle,
    state: State<'_, AppState>,
    suggested_name: String,
    extension: String,
    content: String,
) -> serde_json::Value {
    let ext = notebook_assets::sanitize_ext(&extension);
    // suggested_name comes from the frontend: sanitize before appending the extension (path
    // separators could pre-navigate the dialog to any directory).
    let base_name = notebook_assets::sanitize_export_file_name(&suggested_name, "untitled");

    // Type name and extension share one source (kernel vocabulary).
    let file_type = hifishifter_kernel::file_types::notebook_document(&ext);
    let picked = crate::platform::dialog::FileDialog::new()
        .add_filter(file_type.name(), &file_type.extension_refs())
        .set_file_name(format!("{base_name}.{ext}"))
        .save_file(app);
    let Some(output_path) = picked else {
        return json!({ "ok": true, "canceled": true });
    };
    if extension_of(&output_path) != ext {
        return json!({ "ok": false, "error": ErrorCode::NotebookExportExtensionMismatch.code() });
    }

    let assets = state.notebook_assets_snapshot();
    // Replace back to front so earlier replacements do not invalidate later indices.
    let refs = scan_asset_refs(&content);
    let mut out = content;
    let mut missing = Vec::new();
    for asset_ref in refs.into_iter().rev() {
        let Some(asset) = assets.get(&asset_ref.id) else {
            missing.push(asset_ref.id.clone());
            continue;
        };
        if asset.data.is_empty() {
            missing.push(asset_ref.id.clone());
            continue;
        }
        // The mime in the project file may be any value written by an old version: filter it
        // with the same sanitizer, or `data:{mime};base64,...` could turn an image reference into
        // an executable document.
        let mime = notebook_assets::sanitize_asset_mime(&asset.mime, &asset.ext);
        out.replace_range(
            asset_ref.start..asset_ref.end,
            &format!("data:{mime};base64,{}", asset.data),
        );
    }

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(error) = std::fs::create_dir_all(parent) {
                return json!({
                    "ok": false,
                    "error": format!("notebook_export_mkdir_failed: {error}")
                });
            }
        }
    }
    match std::fs::write(&output_path, out.as_bytes()) {
        Ok(()) => json!({
            "ok": true,
            "canceled": false,
            "path": output_path.display().to_string(),
            "missingAssets": missing,
        }),
        Err(error) => json!({ "ok": false, "error": error.to_string() }),
    }
}

/// Save an attachment's content to a user-chosen path (extract a file from the embedded data).
pub(super) fn save_asset_as(
    app: &tauri::AppHandle,
    state: State<'_, AppState>,
    asset_id: String,
    suggested_name: Option<String>,
) -> serde_json::Value {
    let asset = {
        let p = state.project.lock_or_recover();
        p.notebook_assets.get(&asset_id).cloned()
    };
    let Some(asset) = asset else {
        return json!({ "ok": false, "error": ErrorCode::NotebookAssetNotFound.code() });
    };
    let bytes = match b64_decode(&asset.data) {
        Ok(bytes) => bytes,
        Err(error) => return json!({ "ok": false, "error": error }),
    };
    let fallback = format!("{asset_id}.{}", notebook_assets::sanitize_ext(&asset.ext));
    // suggested_name comes from the frontend and asset_id from the project file (possibly
    // hand-edited): neither is trusted, both go through the sanitizer.
    let name = notebook_assets::sanitize_export_file_name(
        suggested_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&fallback),
        "asset",
    );
    // Save-as is the only save dialog that sets just a file name, so it needs a type filter too
    // (otherwise any extension); the type name is derived from the asset extension.
    let file_type = hifishifter_kernel::file_types::FileType::asset(&asset.ext);
    let picked = crate::platform::dialog::FileDialog::new()
        .set_file_name(name)
        .add_filter(file_type.name(), &file_type.extension_refs())
        .save_file(app);
    let Some(output_path) = picked else {
        return json!({ "ok": true, "canceled": true });
    };
    match std::fs::write(&output_path, &bytes) {
        Ok(()) => {
            json!({ "ok": true, "canceled": false, "path": output_path.display().to_string() })
        }
        Err(error) => json!({ "ok": false, "error": error.to_string() }),
    }
}

/// Attachment tidy-up on save (shared by all save paths). With embedded storage only one thing
/// remains: drop unreferenced entries so the project file does not grow forever.
pub(crate) fn prepare_assets_for_save(state: &AppState) {
    let removed = state.prune_notebook_assets();
    if removed > 0 {
        log::info!("[notebook] 保存时清理了 {removed} 条未引用附件");
    }
}

/// Load the attachment registry on project open (bytes already came in with the project file).
pub(crate) fn bind_assets_on_open(state: &AppState, assets: NotebookAssetMap) {
    let mut p = state.project.lock_or_recover();
    p.notebook_assets = assets;
}
