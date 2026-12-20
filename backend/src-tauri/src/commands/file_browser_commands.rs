// Command wrappers split out of the `commands.rs` facade; logic stays in commands/file_browser.rs.
use super::*;
use crate::state::AppState;
use hifishifter_kernel::error_code::ErrorCode;
use tauri::State;

/// List directory contents. async + `spawn_blocking`: stat cost scales with entry count (about
/// 400 ms for 20k files) and a sync command would freeze the whole app, as in
/// `search_files_recursive`.
#[tauri::command(rename_all = "camelCase")]
pub async fn list_directory(
    dir_path: String,
    options: Option<file_browser::ListDirectoryOptions>,
) -> Result<Vec<file_browser::FileEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || file_browser::list_directory(dir_path, options))
        .await
        .unwrap_or_else(|error| Err(format!("list directory task failed: {error}")))
}

/// Batch-query existence and kind of paths (drag and drop: "is this a directory?"). async +
/// `spawn_blocking`: `stat` can take tens of ms per path on slow or network disks.
#[tauri::command(rename_all = "camelCase")]
pub async fn stat_paths(paths: Vec<String>) -> Vec<file_browser::PathStat> {
    tauri::async_runtime::spawn_blocking(move || file_browser::stat_paths(paths))
        .await
        .unwrap_or_default()
}

/// Expand one or more directories into per-directory media file lists. async +
/// `spawn_blocking` for the same reason as `list_directory` (large recursive enumeration).
#[tauri::command(rename_all = "camelCase")]
pub async fn collect_folder_media(
    dirs: Vec<String>,
    options: Option<file_browser::CollectFolderMediaOptions>,
) -> file_browser::FolderMediaScan {
    tauri::async_runtime::spawn_blocking(move || file_browser::collect_folder_media(dirs, options))
        .await
        .unwrap_or_else(|_| file_browser::FolderMediaScan {
            groups: Vec::new(),
            total_files: 0,
            truncated: false,
            rejected: Vec::new(),
        })
}

/// Create a directory under `parentDir` and return its absolute path.
#[tauri::command(rename_all = "camelCase")]
pub fn create_directory(
    state: State<'_, AppState>,
    parent_dir: String,
    name: String,
) -> Result<String, String> {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "create_directory",
            Err("panic in command: create_directory".to_string()),
            || {
                file_browser::create_directory(
                    parent_dir,
                    name,
                    state.config_dir.get().map(|p| p.as_path()),
                )
            },
        )
    }
}

/// Rename `path` to `newName` in the same directory and return the new path.
#[tauri::command(rename_all = "camelCase")]
pub fn rename_path(
    state: State<'_, AppState>,
    path: String,
    new_name: String,
) -> Result<String, String> {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "rename_path",
            Err("panic in command: rename_path".to_string()),
            || {
                file_browser::rename_path(
                    path,
                    new_name,
                    state.config_dir.get().map(|p| p.as_path()),
                )
            },
        )
    }
}

/// Move paths to the recycle bin (`permanent` deletes for good). async + `spawn_blocking`
/// (deleting a big directory via the shell can take seconds). Returns `Result<Value, String>`
/// because Tauri requires it for async commands; per-item failures stay in the JSON
/// (`ok:false` + `error`) and only a pool join failure is `Err`.
#[tauri::command(rename_all = "camelCase")]
pub async fn delete_paths(
    state: State<'_, AppState>,
    paths: Vec<String>,
    permanent: bool,
) -> Result<serde_json::Value, String> {
    // `State` cannot cross threads; take the config directory as an owned PathBuf first.
    let config_dir = state.config_dir.get().cloned();
    tauri::async_runtime::spawn_blocking(move || {
        file_browser::delete_paths(paths, permanent, config_dir.as_deref())
    })
    .await
    .map_err(|error| format!("delete task failed: {error}"))
}

#[tauri::command(rename_all = "camelCase")]
pub async fn get_audio_file_info(file_path: String) -> Result<file_browser::AudioFileInfo, String> {
    // Not a sync command: media without duration metadata (MPEG-TS, some MKV/AVI) needs a full
    // packet-stream walk (like get_media_audio_streams), which would freeze the UI thread.
    // Offloaded to the blocking pool; a panic becomes `Err` via JoinError.
    tauri::async_runtime::spawn_blocking(move || {
        common::guard_command(
            "get_audio_file_info",
            Err("panic in command: get_audio_file_info".to_string()),
            || file_browser::get_audio_file_info(file_path),
        )
    })
    .await
    .map_err(|error| format!("audio info task failed: {error}"))?
}

#[tauri::command(rename_all = "camelCase")]
pub async fn get_media_audio_streams(
    file_path: String,
) -> Result<Vec<hifishifter_kernel::media::MediaAudioStream>, String> {
    // Large videos without duration metadata need a full packet-stream walk; run on the
    // blocking pool.
    tauri::async_runtime::spawn_blocking(move || file_browser::list_media_audio_streams(file_path))
        .await
        .map_err(|e| format!("media stream task failed: {e}"))?
}

#[tauri::command(rename_all = "camelCase")]
pub async fn read_audio_preview(
    file_path: String,
    max_frames: Option<u32>,
) -> Result<file_browser::AudioPreviewData, String> {
    // The preview decodes an audio prefix (up to about 480k frames, about 4 MB PCM); run on the
    // blocking pool like the other decoding commands.
    tauri::async_runtime::spawn_blocking(move || {
        file_browser::read_audio_preview(file_path, max_frames)
    })
    .await
    .map_err(|e| format!("read_audio_preview task failed: {e}"))?
}

#[tauri::command(rename_all = "camelCase")]
pub async fn search_files_recursive(
    dir_path: String,
    query: String,
    options: Option<hifishifter_kernel::search::SearchOptions>,
) -> Result<Vec<file_browser::FileEntry>, String> {
    // Recursive walks of deep trees can be slow; run on the blocking pool.
    tauri::async_runtime::spawn_blocking(move || {
        file_browser::search_files_recursive(dir_path, query, options)
    })
    .await
    .unwrap_or_else(|error| Err(format!("search task failed: {error}")))
}

/// Reveal paths in the system file manager (multi-select highlight; opens the first directory
/// when all are directories). Same implementation as `reveal_export_paths`; the names differ
/// only so call sites read right.
#[tauri::command(rename_all = "camelCase")]
pub fn reveal_paths_in_file_manager(
    app: tauri::AppHandle,
    paths: Vec<String>,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "reveal_paths_in_file_manager",
            serde_json::json!({ "ok": false, "error": "panic in command: reveal_paths_in_file_manager" }),
            || common::reveal_paths_in_file_manager(&app, paths, "no paths given"),
        )
    }
}

/// Open a path with the system default program. The app's own directories are refused
/// (`imported_media`, render cache, logs, config): otherwise "write a file" and "execute it"
/// would chain together.
#[tauri::command(rename_all = "camelCase")]
pub fn open_path_with_default_app(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> serde_json::Value {
    {
        // Panic guard: a panic across the Win32 FFI boundary would abort the app.
        common::guard_command(
            "open_path_with_default_app",
            serde_json::json!({ "ok": false, "error": "panic in command: open_path_with_default_app" }),
            || {
                if file_browser::is_inside_app_dirs(
                    std::path::Path::new(&path),
                    state.config_dir.get().map(|p| p.as_path()),
                ) {
                    return serde_json::json!({ "ok": false, "error": ErrorCode::ProtectedPath.code() });
                }
                common::open_path_with_default_app(&app, &path)
            },
        )
    }
}

/// Batch-transliterate text into searchable Latin forms (pinyin / romaji / hangul
/// decomposition). The frontend calls it once **when building the index** (shortcut panel
/// action names, font names), not per keystroke.
#[tauri::command(rename_all = "camelCase")]
pub fn transliterate(
    texts: Vec<String>,
    options: Option<hifishifter_kernel::search::SearchOptions>,
) -> Vec<hifishifter_kernel::search::TranslitResult> {
    common::guarded("transliterate", || {
        hifishifter_kernel::search::transliterate_batch(&texts, &options.unwrap_or_default())
    })
}
