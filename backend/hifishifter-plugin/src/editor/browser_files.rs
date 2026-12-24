//! Plugin file browser, effective only for real directories the user explicitly selected
//! (`browser_roots`); the three read-only media probes also accept explicitly named absolute
//! media paths.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/browser_files.md
use super::session::EditorSession;
use hifishifter_plugin_core::sync::MutexExt;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

impl EditorSession {
    /// Registers the canonical path after the system picker succeeds; symlinks escaping the chosen
    /// directory are still refused.
    pub(super) fn grant_browser_directory(&self, path: &Path) -> Result<String, String> {
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        if !path.is_dir() {
            return Err("not a real directory".into());
        }
        let text = path
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned();
        self.browser_roots.lock_or_recover().push(path);
        Ok(text)
    }
    /// Browse grants cover directories and metadata only; audio is still imported by REAPER and
    /// supplied by ARA.
    fn browser_path(&self, input: &str) -> Result<PathBuf, String> {
        let path = Path::new(input).canonicalize().map_err(|e| e.to_string())?;
        if !self
            .browser_roots
            .lock_or_recover()
            .iter()
            .any(|root| path.starts_with(root))
        {
            return Err("select this folder in the native folder picker first".into());
        }
        Ok(path)
    }
    /// Path criterion for read-only probing of a media file (metadata / decode prefix / container
    /// stream list): never enumerates directories, never writes. Unlike `browser_path` it also
    /// accepts explicitly named absolute media paths (see the design notes).
    fn browser_media_path(&self, input: &str) -> Result<PathBuf, String> {
        if let Ok(path) = self.browser_path(input) {
            return Ok(path);
        }
        let path = Path::new(input);
        if !path.is_absolute() || !hifishifter_kernel::media::is_media_extension(path) {
            return Err("an absolute media path is required outside a selected folder".into());
        }
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        if !path.is_file() {
            return Err("not a file".into());
        }
        Ok(path)
    }
    pub(super) fn browser_command(&self, command: &str, input: &Value) -> Result<Value, String> {
        match command {
            "list_directory" | "search_files_recursive" => {
                let dir =
                    self.browser_path(input["dirPath"].as_str().ok_or("directory missing")?)?;
                let hidden = input["options"]["includeHidden"].as_bool().unwrap_or(false);
                let mut result = Vec::new();
                let mut pending = vec![dir];
                let query = input["query"].as_str().unwrap_or("").to_lowercase();
                let mut visited = std::collections::BTreeSet::new();
                while let Some(dir) = pending.pop() {
                    if !visited.insert(dir.clone()) {
                        continue;
                    }
                    if visited.len() > 4096 {
                        return Err("folder search budget exceeded".into());
                    }
                    for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
                        if result.len() >= 10000 {
                            return Err("directory entry budget exceeded".into());
                        }
                        let entry = entry.map_err(|e| e.to_string())?;
                        let name = entry.file_name().to_string_lossy().into_owned();
                        // Skip non-UTF-8 paths instead of `to_string_lossy`: the JSON protocol
                        // cannot round-trip them and the `?` below would fail the whole listing.
                        let entry_path = entry.path();
                        let Some(raw_path) = entry_path.to_str() else {
                            continue;
                        };
                        // Same hidden criterion as the kernel/standalone App (a file attribute on
                        // Windows, not a leading dot).
                        if !hidden {
                            let is_hidden = match entry.metadata() {
                                Ok(meta) => {
                                    hifishifter_kernel::folder_scan::is_hidden_entry(&meta, &name)
                                }
                                Err(_) => name.starts_with('.'),
                            };
                            if is_hidden {
                                continue;
                            }
                        }
                        let Ok(path) = self.browser_path(raw_path) else {
                            continue;
                        };
                        let meta = path.metadata().map_err(|e| e.to_string())?;
                        if command == "search_files_recursive" && meta.is_dir() {
                            pending.push(path.clone());
                        }
                        if command == "search_files_recursive"
                            && !name.to_lowercase().contains(&query)
                        {
                            continue;
                        }
                        let modified = meta
                            .modified()
                            .ok()
                            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs_f64());
                        let text = path
                            .to_string_lossy()
                            .trim_start_matches(r"\\?\")
                            .to_owned();
                        result.push(json!({"name":name,"path":text,"isDir":meta.is_dir(),"size":if meta.is_file(){Some(meta.len())}else{None},
                        "extension":path.extension().map(|e|e.to_string_lossy().to_string()),"modifiedTime":modified}));
                    }
                }
                result.sort_by_key(|entry| {
                    (
                        !entry["isDir"].as_bool().unwrap_or(false),
                        entry["name"].as_str().unwrap_or("").to_lowercase(),
                    )
                });
                Ok(json!(result))
            }
            "get_audio_file_info" => {
                let path =
                    self.browser_media_path(input["filePath"].as_str().ok_or("file missing")?)?;
                let info = hifishifter_kernel::audio_utils::try_read_wav_info(&path, 0)
                    .ok_or("unsupported audio metadata")?;
                Ok(
                    json!({"sampleRate":info.sample_rate,"channels":info.channels,"durationSec":info.duration_sec,"totalFrames":info.total_frames}),
                )
            }
            // Read-only media probes; criterion in `browser_media_path`.
            "read_audio_preview" => {
                let path =
                    self.browser_media_path(input["filePath"].as_str().ok_or("file missing")?)?;
                // Capped like the standalone App: a preview needs the first seconds, and decoding a
                // 1-hour track whole would take gigabytes. `maxFrames` comes from the frontend
                // (default 10 s at 48 kHz).
                let max = input["maxFrames"]
                    .as_u64()
                    .unwrap_or(480_000)
                    .clamp(1, 4_800_000) as usize;
                let (sample_rate, channels, samples) =
                    hifishifter_kernel::media::decode_media_audio_prefix_f32(&path, None, max)?;
                let channels = channels.max(1) as usize;
                let frames = (samples.len() / channels).min(max);
                let bytes = samples[..frames * channels]
                    .iter()
                    .flat_map(|sample| sample.to_le_bytes())
                    .collect::<Vec<u8>>();
                use base64::Engine as _;
                Ok(json!({
                    "sampleRate": sample_rate,
                    "channels": channels,
                    "pcmBase64": base64::engine::general_purpose::STANDARD.encode(&bytes),
                }))
            }
            "get_media_audio_streams" => {
                let path =
                    self.browser_media_path(input["filePath"].as_str().ok_or("file missing")?)?;
                Ok(
                    serde_json::to_value(hifishifter_kernel::media::list_audio_streams(&path)?)
                        .map_err(|e| e.to_string())?,
                )
            }
            // Folder-import scan: admission must be `browser_path` (the scan enumerates the whole
            // subtree) and output goes through `display_path` (strips the `\\?\` prefix before the
            // paths go back to REAPER).
            "collect_folder_media" => {
                let dirs = input["dirs"].as_array().ok_or("directory list missing")?;
                if dirs.len() > 64 {
                    return Err("directory list budget exceeded".into());
                }
                let mut granted = Vec::with_capacity(dirs.len());
                for raw in dirs {
                    let Some(text) = raw.as_str() else { continue };
                    granted.push(display_path(&self.browser_path(text)?));
                }
                let options = match input.get("options") {
                    Some(value) if !value.is_null() => Some(
                        serde_json::from_value::<
                            hifishifter_kernel::folder_scan::CollectFolderMediaOptions,
                        >(value.clone())
                        .map_err(|e| e.to_string())?,
                    ),
                    _ => None,
                };
                let scan = hifishifter_kernel::folder_scan::collect_folder_media(granted, options);
                Ok(serde_json::to_value(scan).map_err(|e| e.to_string())?)
            }
            "stat_paths" => {
                let paths = input["paths"].as_array().ok_or("paths missing")?;
                if paths.len() > 512 {
                    return Err("path list budget exceeded".into());
                }
                Ok(json!(paths
                    .iter()
                    .map(|input| {
                        let text = input.as_str().unwrap_or("");
                        match self.browser_path(text) {
                            Ok(path) => json!({"path":text,"exists":true,"isDir":path.is_dir()}),
                            Err(_) => json!({"path":text,"exists":false,"isDir":false}),
                        }
                    })
                    .collect::<Vec<_>>()))
            }
            // Write operations touch only the material directories the user selected, within the
            // `browser_path` boundary; a new directory's target does not exist yet, so the parent
            // and the name itself are validated.
            "create_directory" => {
                let parent = self.browser_path(
                    input["parentDir"]
                        .as_str()
                        .ok_or("parent directory missing")?,
                )?;
                if !parent.is_dir() {
                    return Err("parent is not a directory".into());
                }
                let name = validate_entry_name(input["name"].as_str().unwrap_or_default())?;
                let target = parent.join(&name);
                if target.exists() {
                    return Err("name_exists".into());
                }
                std::fs::create_dir(&target).map_err(|e| e.to_string())?;
                Ok(json!(display_path(&target)))
            }
            "rename_path" => {
                let source = self.browser_path(input["path"].as_str().ok_or("path missing")?)?;
                let name = validate_entry_name(input["newName"].as_str().unwrap_or_default())?;
                let parent = source
                    .parent()
                    .ok_or_else(|| "cannot rename a root path".to_string())?;
                let target = parent.join(&name);
                if target == source {
                    // Unchanged name counts as success (a case-only change is the same on Windows).
                    return Ok(json!(display_path(&source)));
                }
                if target.exists() {
                    return Err("name_exists".into());
                }
                std::fs::rename(&source, &target).map_err(|e| e.to_string())?;
                Ok(json!(display_path(&target)))
            }
            "delete_paths" => {
                let paths = input["paths"].as_array().ok_or("paths missing")?;
                if paths.len() > 512 {
                    return Err("path list budget exceeded".into());
                }
                // Default is the recycle bin, not permanent delete: user material is outside this
                // app's undo stack (the frontend passes `permanent` only for Shift+Delete).
                let permanent = input["permanent"].as_bool().unwrap_or(false);
                let mut deleted = 0usize;
                let mut errors = Vec::new();
                for raw in paths {
                    let Some(text) = raw.as_str() else { continue };
                    let Ok(path) = self.browser_path(text) else {
                        errors.push(format!("not authorized: {text}"));
                        continue;
                    };
                    let result = if permanent {
                        if path.is_dir() {
                            std::fs::remove_dir_all(&path)
                        } else {
                            std::fs::remove_file(&path)
                        }
                    } else {
                        trash::delete(&path).map_err(|e| std::io::Error::other(e.to_string()))
                    };
                    match result {
                        Ok(()) => deleted += 1,
                        Err(error) => errors.push(format!("{text}: {error}")),
                    }
                }
                Ok(if errors.is_empty() {
                    json!({"ok": true, "deleted": deleted})
                } else {
                    json!({"ok": false, "deleted": deleted, "error": errors.join("; ")})
                })
            }
            "reveal_paths_in_file_manager" => {
                let paths = input["paths"].as_array().ok_or("paths missing")?;
                if paths.len() > 64 {
                    return Err("path list budget exceeded".into());
                }
                let mut opened = 0usize;
                let mut errors = Vec::new();
                for raw in paths {
                    let Some(text) = raw.as_str() else { continue };
                    let Ok(path) = self.browser_path(text) else {
                        errors.push(format!("not authorized: {text}"));
                        continue;
                    };
                    // Open a directory directly; for a file open its directory (enough, without the
                    // extra COM work of `SHOpenFolderAndSelectItems`).
                    let target = if path.is_dir() {
                        path.clone()
                    } else {
                        path.parent().map(Path::to_path_buf).unwrap_or(path.clone())
                    };
                    match reveal_directory(&target) {
                        Ok(()) => opened += 1,
                        Err(error) => errors.push(format!("{text}: {error}")),
                    }
                }
                Ok(json!({"ok": true, "count": opened, "error": errors.join("; ")}))
            }
            "open_path_with_default_app" => {
                let path = self.browser_path(input["path"].as_str().ok_or("path missing")?)?;
                open_with_default_app(&path)?;
                Ok(json!({"ok": true}))
            }
            _ => Err("file browser operation unavailable in plugin".into()),
        }
    }
}

/// Display path: strips the Windows extended-length prefix, same form as
/// `grant_browser_directory`.
fn display_path(path: &Path) -> String {
    path.to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_owned()
}

/// Validates a single name for create/rename: it is `join`ed onto an authorized directory, so
/// separators and `.`/`..` could escape it, and Windows reserved characters are illegal on most
/// file systems.
fn validate_entry_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("name_empty".into());
    }
    if name == "." || name == ".." {
        return Err("name_invalid".into());
    }
    if name.len() > 255 {
        return Err("name_too_long".into());
    }
    if name.chars().any(|c| {
        matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()
    }) {
        return Err("name_invalid".into());
    }
    Ok(name.to_owned())
}

/// Opens a file with the system default program (Windows).
#[cfg(windows)]
pub(crate) fn open_with_default_app(path: &Path) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let operation = HSTRING::from("open");
    let target = HSTRING::from(path.to_string_lossy().as_ref());
    // SAFETY: both HSTRINGs live for this call; the other arguments are NULL as documented.
    let result = unsafe { ShellExecuteW(None, &operation, &target, None, None, SW_SHOWNORMAL) };
    // Per Microsoft docs, a return value <= 32 means failure (an error code, not an HINSTANCE).
    if result.0 as usize <= 32 {
        return Err(format!(
            "could not open the file (code {})",
            result.0 as usize
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn open_with_default_app(path: &Path) -> Result<(), String> {
    crate::editor::platform_services::open_with_default_app(path)
}

#[cfg(test)]
mod tests;

/// Native real-folder picker: no file-then-parent trick, no virtual Shell locations. The parameter
/// is `NativeWindow` (`usize`), not `HWND`: the caller is platform-independent and only the
/// platform implementation turns the integer back into `HWND` / `NSView*` / `GtkWidget*`.
#[cfg(windows)]
pub(super) fn pick_directory(
    window: crate::editor::gui::NativeWindow,
) -> Result<Option<PathBuf>, String> {
    use std::ffi::c_void;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
        SIGDN_FILESYSPATH,
    };
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| e.to_string())?;
        dialog
            .SetOptions(
                dialog.GetOptions().map_err(|e| e.to_string())?
                    | FOS_PICKFOLDERS
                    | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST,
            )
            .map_err(|e| e.to_string())?;
        if let Err(error) = dialog.Show(Some(HWND(window as *mut c_void))) {
            if error.code().0 as u32 == 0x800704c7 {
                return Ok(None);
            }
            return Err(error.to_string());
        }
        let item = dialog.GetResult().map_err(|e| e.to_string())?;
        let value = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|e| e.to_string())?;
        let text = value.to_string().map_err(|e| e.to_string());
        CoTaskMemFree(Some(value.0.cast()));
        Ok(Some(PathBuf::from(text?)))
    }
}

/// Native real-folder picker (macOS / Linux). Returns `Ok(None)` on user cancel, not an error:
/// cancel is normal operation, a dialog that cannot open is the fault.
#[cfg(not(windows))]
pub(super) fn pick_directory(
    _window: crate::editor::gui::NativeWindow,
) -> Result<Option<PathBuf>, String> {
    crate::editor::platform_services::pick_directory()
}

/// Native "save as" dialog (diagnostic export), same COM pattern as [`pick_directory`]. No `rfd`:
/// the plugin does not pull in Tauri and `IFileSaveDialog` is in the same `Win32_UI_Shell`
/// feature. Cancel (`0x800704c7`) returns `Ok(None)` like the folder picker.
#[cfg(windows)]
pub(super) fn pick_save_path(
    window: crate::editor::gui::NativeWindow,
    file_name: &str,
    file_type: &hifishifter_kernel::file_types::FileType,
) -> Result<Option<PathBuf>, String> {
    use std::ffi::c_void;
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileSaveDialog, IFileSaveDialog, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT,
        SIGDN_FILESYSPATH,
    };
    // Reject an empty filter explicitly: an empty COMDLG_FILTERSPEC silently degrades to "all
    // files" (users saved a .zip diagnostic bundle as .txt).
    if !file_type.is_usable() {
        return Err("file dialog filter has no usable extension".into());
    }
    // The three HSTRINGs must live until SetFileTypes returns (PCWSTR is a raw pointer; same
    // note as in pick_open_path).
    let title = HSTRING::from(file_type.name());
    let name = HSTRING::from(file_type.name());
    let spec = HSTRING::from(file_type.com_pattern());
    let default_extension = HSTRING::from(file_type.default_extension());
    unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| e.to_string())?;
        dialog
            .SetOptions(
                dialog.GetOptions().map_err(|e| e.to_string())?
                    | FOS_FORCEFILESYSTEM
                    | FOS_OVERWRITEPROMPT,
            )
            .map_err(|e| e.to_string())?;
        // The save dialog needs SetFileTypes too, or the type dropdown is empty ("all files" only);
        // the open dialog (see pick_open_path) always did it, so this is no platform limit.
        dialog.SetTitle(&title).map_err(|e| e.to_string())?;
        let filters = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(name.as_ptr()),
            pszSpec: PCWSTR(spec.as_ptr()),
        }];
        dialog.SetFileTypes(&filters).map_err(|e| e.to_string())?;
        dialog
            .SetFileName(&HSTRING::from(file_name))
            .map_err(|e| e.to_string())?;
        dialog
            .SetDefaultExtension(&default_extension)
            .map_err(|e| e.to_string())?;
        if let Err(error) = dialog.Show(Some(HWND(window as *mut c_void))) {
            // 0x800704c7 is ERROR_CANCELLED.
            if error.code().0 as u32 == 0x800704c7 {
                return Ok(None);
            }
            return Err(error.to_string());
        }
        let item = dialog.GetResult().map_err(|e| e.to_string())?;
        let value = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|e| e.to_string())?;
        let text = value.to_string().map_err(|e| e.to_string());
        CoTaskMemFree(Some(value.0.cast()));
        Ok(Some(PathBuf::from(text?)))
    }
}

/// macOS / Linux save-as dialog (`GtkFileChooserNative` / `NSSavePanel`); cancel returns
/// `Ok(None)` like Windows (see the `platform_services` module docs).
#[cfg(not(windows))]
pub(super) fn pick_save_path(
    _window: crate::editor::gui::NativeWindow,
    file_name: &str,
    file_type: &hifishifter_kernel::file_types::FileType,
) -> Result<Option<PathBuf>, String> {
    crate::editor::platform_services::pick_save_path(file_name, file_type)
}

/// Native "open file" dialog with one extension filter (MIDI import). The standalone App uses
/// `rfd` while the plugin pulls in no Tauri/rfd; `IFileOpenDialog` is in the `Win32_UI_Shell`
/// feature already used by [`pick_directory`]. The command name matches the App's
/// (`open_midi_dialog`), so the frontend does not branch on mode. Cancel (`0x800704c7`) returns
/// `Ok(None)` like the other dialogs.
#[cfg(windows)]
pub(super) fn pick_open_path(
    window: crate::editor::gui::NativeWindow,
    file_type: &hifishifter_kernel::file_types::FileType,
) -> Result<Option<PathBuf>, String> {
    use std::ffi::c_void;
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
        SIGDN_FILESYSPATH,
    };
    if !file_type.is_usable() {
        return Err("file dialog filter has no usable extension".into());
    }
    // Both HSTRINGs must live until SetFileTypes returns (PCWSTR is a raw pointer).
    let name = HSTRING::from(file_type.name());
    let spec = HSTRING::from(file_type.com_pattern());
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| e.to_string())?;
        dialog
            .SetOptions(
                dialog.GetOptions().map_err(|e| e.to_string())?
                    | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST
                    | FOS_FILEMUSTEXIST,
            )
            .map_err(|e| e.to_string())?;
        let filters = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(name.as_ptr()),
            pszSpec: PCWSTR(spec.as_ptr()),
        }];
        dialog.SetFileTypes(&filters).map_err(|e| e.to_string())?;
        if let Err(error) = dialog.Show(Some(HWND(window as *mut c_void))) {
            if error.code().0 as u32 == 0x800704c7 {
                return Ok(None);
            }
            return Err(error.to_string());
        }
        let item = dialog.GetResult().map_err(|e| e.to_string())?;
        let value = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|e| e.to_string())?;
        let text = value.to_string().map_err(|e| e.to_string());
        CoTaskMemFree(Some(value.0.cast()));
        Ok(Some(PathBuf::from(text?)))
    }
}

/// macOS / Linux open dialog with one extension filter (MIDI import).
#[cfg(not(windows))]
pub(super) fn pick_open_path(
    _window: crate::editor::gui::NativeWindow,
    file_type: &hifishifter_kernel::file_types::FileType,
) -> Result<Option<PathBuf>, String> {
    crate::editor::platform_services::pick_open_path(file_type)
}

/// Opens a directory in the system file manager (Windows). On failure the caller still reports the
/// path to the user (selectable, copyable); see the design notes for why this is not a host limit.
#[cfg(windows)]
pub(super) fn reveal_directory(path: &Path) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let operation = HSTRING::from("open");
    let target = HSTRING::from(path.to_string_lossy().as_ref());
    // SAFETY: both HSTRINGs live for this call; the other arguments are NULL as documented.
    let result = unsafe { ShellExecuteW(None, &operation, &target, None, None, SW_SHOWNORMAL) };
    // Per Microsoft docs, a return value <= 32 means failure (an error code, not an HINSTANCE).
    if result.0 as usize <= 32 {
        return Err(format!(
            "could not open the file manager (code {})",
            result.0 as usize
        ));
    }
    Ok(())
}

/// macOS / Linux: shows this directory in the system file manager.
#[cfg(not(windows))]
pub(super) fn reveal_directory(path: &Path) -> Result<(), String> {
    crate::editor::platform_services::reveal_directory(path)
}
