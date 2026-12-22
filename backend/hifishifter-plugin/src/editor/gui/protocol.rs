//! Pure-function contract between page and native: message shape, size, asset paths, MIME,
//! navigation allow-list.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/gui/protocol.md

// `dead_code` is allowed on Windows: the consumers are the macOS/Linux primitives, but the checks
// must keep compiling.
#![cfg_attr(windows, allow(dead_code))]

use std::path::{Path, PathBuf};

/// Byte limit of one page message (1 MiB).
pub(crate) const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// Upper bound of the frontend `id` (a JS `Number` is exact only up to 2^53-1).
pub(crate) const MAX_ID: u64 = 9_007_199_254_740_991;

/// Custom scheme and page address (shared by macOS and Linux); not `file://`, see the design
/// notes.
pub(crate) const SCHEME: &str = "hfs-plugin";
pub(crate) const ORIGIN: &str = "hfs-plugin://local/";
pub(crate) const PAGE_URL: &str = "hfs-plugin://local/plugin.html";

/// The first message after the page script installs its listener (outside the command table).
pub(crate) const PAGE_READY: &str = "plugin_ready";

/// Periodic page memory self-report (every 15 s), like [`PAGE_READY`].
pub(crate) const PAGE_HEAP: &str = "plugin_heap";

/// Validates a page message and returns the request object (`None`: drop it).
pub(crate) fn parse_request(text: &str, view_id: &str) -> Option<serde_json::Value> {
    if text.len() > MAX_MESSAGE_BYTES {
        return None;
    }
    let request = serde_json::from_str::<serde_json::Value>(text).ok()?;
    if request["version"] != 1 || request["viewId"] != view_id {
        return None;
    }
    let id = request["id"].as_u64()?;
    if id == 0 || id > MAX_ID {
        return None;
    }
    Some(request)
}

/// Resource extension to MIME type (hand-written: one wrong entry means a blank page).
pub(crate) fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html") | Some("htm") => "text/html",
        Some("js") | Some("mjs") => "text/javascript",
        Some("css") => "text/css",
        Some("json") => "application/json",
        Some("wasm") => "application/wasm",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("map") => "application/json",
        _ => "application/octet-stream",
    }
}

/// Resolves a custom-scheme request path to a real file under `Resources/frontend`.
///
/// Three checks, all required:
/// 1. Reject absolute paths and `..` segments: the request path comes from the page, which
///    injected script can rewrite.
/// 2. Compare prefixes after `canonicalize`; otherwise a sibling like `frontend-evil/` passes.
/// 3. It must be a file: a directory makes `fs::read` fail with a message that leaks contents.
pub(crate) fn resolve_asset(root: &Path, request_path: &str) -> Option<PathBuf> {
    let relative = request_path.trim_start_matches('/');
    if relative.is_empty() || relative.contains('\\') || relative.contains('\0') {
        return None;
    }
    let mut path = root.to_path_buf();
    for segment in relative.split('/') {
        // Reject empty segments (`a//b`), `.` and `..`: the page has no business using them and
        // relaxing any adds a special case.
        if segment.is_empty() || segment == "." || segment == ".." {
            return None;
        }
        path.push(segment);
    }
    let canonical_root = root.canonicalize().ok()?;
    let canonical = path.canonicalize().ok()?;
    if !canonical.starts_with(&canonical_root) || !canonical.is_file() {
        return None;
    }
    Some(canonical)
}

/// Wraps JSON text into a safe JS expression: `window.__hfsDeliver(JSON.parse('...'))`.
///
/// Receipts carry user data, so the JSON is passed as an escaped string and parsed, never
/// spliced in as an object literal.
pub(crate) fn js_expression(json: &str) -> String {
    let mut escaped = String::with_capacity(json.len() + 32);
    for character in json.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '\'' => escaped.push_str("\\'"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            // Also escape these: before ES2019 U+2028/2029 terminate string literals; escaping
            // costs nothing and avoids blank pages on old WebKit.
            '\u{2028}' => escaped.push_str("\\u2028"),
            '\u{2029}' => escaped.push_str("\\u2029"),
            _ => escaped.push(character),
        }
    }
    format!("window.__hfsDeliver(JSON.parse('{escaped}'))")
}

/// Navigation allow-list: only pages of this bundle. The check is a prefix: the real boundary
/// is scheme plus host (`hfs-plugin://local/`), not the path.
pub(crate) fn is_allowed_navigation(uri: &str) -> bool {
    uri.starts_with(ORIGIN)
}

#[cfg(test)]
mod tests;
