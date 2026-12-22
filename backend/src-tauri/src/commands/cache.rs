//! Render-cache management commands: stats, cleanup and reveal-directory.
//!
//! Scanning the cache directory is slow I/O, so the command layer runs it via
//! `spawn_blocking` (see `commands.rs`).

use crate::state::AppState;
use hifishifter_kernel::render_cache::{self, ClearScope};
use tauri::State;

/// Render-cache stats (usage / entries / categories / session hit rate).
pub(super) fn get_render_cache_stats() -> serde_json::Value {
    let stats = render_cache::stats();
    serde_json::json!({
        "ok": true,
        "enabled": stats.enabled,
        "dir": stats.dir,
        "writable": stats.writable,
        "totalBytes": stats.total_bytes,
        "entries": stats.entries,
        "byKind": stats.by_kind.iter().map(|kind| serde_json::json!({
            "kind": kind.kind,
            "entries": kind.entries,
            "bytes": kind.bytes,
        })).collect::<Vec<_>>(),
        "sessionHits": stats.session_hits,
        "sessionMisses": stats.session_misses,
        "sessionStored": stats.session_stored,
        "sessionWriteErrors": stats.session_write_errors,
        "sessionAccepted": stats.session_accepted,
        "maxSizeBytes": stats.max_size_bytes,
        "maxAgeDays": stats.max_age_days,
    })
}

/// Clean the render cache.
///
/// `scope`: `"all"` (default) / `"currentProject"` / `"olderThan"` / `"otherSampleRates"`.
/// `days` only matters for `olderThan` (default 30).
///
/// Only disk files are deleted; the in-memory cache is untouched, so playing or pending
/// clips keep their PCM and are re-persisted on the next real re-render.
pub(super) fn clear_render_cache(
    state: State<'_, AppState>,
    scope: String,
    days: Option<u32>,
) -> Result<serde_json::Value, String> {
    let scope = match scope.as_str() {
        "currentProject" => ClearScope::CurrentProject,
        "olderThan" => ClearScope::OlderThan(u64::from(days.unwrap_or(30))),
        "otherSampleRates" => ClearScope::OtherSampleRates(state.audio_engine.sample_rate_hz()),
        _ => ClearScope::All,
    };
    let report = render_cache::clear(scope);
    Ok(serde_json::json!({
        "ok": true,
        "removedFiles": report.files,
        "removedBytes": report.bytes,
    }))
}

/// Open the render-cache directory in the system file manager.
pub(super) fn open_render_cache_dir(app: tauri::AppHandle) -> serde_json::Value {
    use tauri_plugin_opener::OpenerExt;

    let dir = render_cache::current_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return serde_json::json!({
            "ok": false,
            "error": format!("create render cache dir failed: {e}"),
        });
    }
    match app.opener().open_path(dir.to_string_lossy(), None::<&str>) {
        Ok(()) => serde_json::json!({ "ok": true, "path": dir.to_string_lossy() }),
        Err(e) => serde_json::json!({
            "ok": false,
            "error": format!("open render cache dir failed: {e}"),
        }),
    }
}

/// Reveal exported audio in the system file manager: selects all rendered files, or opens
/// the target folder when none exist.
///
/// Implemented in `common::reveal_paths_in_file_manager` (shared with the file browser);
/// this only supplies the empty-result message.
pub(super) fn reveal_export_paths(app: tauri::AppHandle, paths: Vec<String>) -> serde_json::Value {
    crate::commands::common::reveal_paths_in_file_manager(&app, paths, "no export paths found")
}
