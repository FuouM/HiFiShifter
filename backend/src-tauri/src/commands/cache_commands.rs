// Command wrappers split out of the `commands.rs` facade; logic stays in commands/cache.rs.
use super::*;
use crate::state::AppState;
use tauri::Manager;

/// Render-cache stats (usage / entries / session hit rate).
///
/// Scans the cache directory, so it runs on the blocking pool.
#[tauri::command(rename_all = "camelCase")]
pub async fn get_render_cache_stats() -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(cache::get_render_cache_stats).await {
        Ok(value) => value,
        Err(e) => serde_json::json!({ "ok": false, "error": format!("{e}") }),
    }
}

/// Clean the render cache (`scope`: all / currentProject / olderThan / otherSampleRates).
#[tauri::command(rename_all = "camelCase")]
pub async fn clear_render_cache(
    app: tauri::AppHandle,
    scope: String,
    days: Option<u32>,
) -> serde_json::Value {
    match tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        cache::clear_render_cache(state, scope, days)
    })
    .await
    {
        Ok(Ok(value)) => value,
        Ok(Err(e)) => serde_json::json!({ "ok": false, "error": e }),
        Err(e) => serde_json::json!({ "ok": false, "error": format!("{e}") }),
    }
}

/// Open the render-cache directory in the system file manager.
#[tauri::command(rename_all = "camelCase")]
pub fn open_render_cache_dir(app: tauri::AppHandle) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "open_render_cache_dir",
            serde_json::json!({ "ok": false, "error": "panic in command: open_render_cache_dir" }),
            || cache::open_render_cache_dir(app),
        )
    }
}

/// Reveal exported audio in the file manager (selects rendered files, else opens the folder).
#[tauri::command(rename_all = "camelCase")]
pub fn reveal_export_paths(app: tauri::AppHandle, paths: Vec<String>) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "reveal_export_paths",
            serde_json::json!({ "ok": false, "error": "panic in command: reveal_export_paths" }),
            || cache::reveal_export_paths(app, paths),
        )
    }
}
