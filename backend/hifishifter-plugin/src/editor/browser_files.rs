//! 插件文件浏览器：只对用户显式选择过的真实目录生效（`browser_roots`）。
//! 目录/元信息读取与建目录/改名/删除/显示都限制在这些根之内；音频仍由 REAPER 导入、
//! ARA 供源。唯一的例外是三个**只读媒体探测**命令（元信息 / 解码前缀 / 容器音轨表），
//! 它们额外接受用户显式指过的绝对媒体路径 —— 判据见 `browser_media_path`。
use super::session::EditorSession;
use hifishifter_plugin_core::sync::MutexExt;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

impl EditorSession {
    /// 系统选择器成功后登记规范路径，符号链接跳出所选目录仍拒绝。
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
    /// 浏览授权只用于目录/元信息；音频仍由REAPER导入和ARA供源。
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
    /// 允许**只读探测**一个媒体文件的路径判据（元信息 / 解码前缀 / 容器音轨表）。
    ///
    /// 【与 `browser_path` 的分工】后者是"列表与写入"的边界：路径必须落在用户在
    /// 原生选择器里显式选过的目录内，且**会枚举目录**。本判据只服务三个只读命令：
    /// 它们要么读文件头、要么解前几秒 PCM、要么列容器里的音轨，**从不枚举目录**，
    /// 也从不写盘。
    ///
    /// 【为什么不能只认授权根】调用点来自用户**显式指过**的文件：原生"导入媒体"
    /// 选择器返回的路径、拖入的文件、或文件浏览器里列出的条目 —— 前两者都不在任何
    /// 授权根里。只认根会让多音轨视频的音轨选择静默退回默认音轨、拖放预览拿不到
    /// 时长（两者都是"看起来能用、其实没生效"）。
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
                        // 【为什么非 UTF-8 路径直接跳过，而不是 `to_string_lossy` 后继续】
                        // 浏览协议走 JSON 字符串，非 UTF-8 的路径**无法无损往返**：`lossy`
                        // 会把不可解码的字节换成 U+FFFD，之后 `canonicalize` 得到的要么是
                        // 另一个路径、要么直接失败 —— 而下面的 `?` 会让**整份目录列表**
                        // 报错。与其列出一个点了就错（或让整页打不开）的条目，不如不列它。
                        // 这只影响无法用 UTF-8 表达的文件名，其余路径不受影响。
                        let entry_path = entry.path();
                        let Some(raw_path) = entry_path.to_str() else {
                            continue;
                        };
                        // 隐藏判据与内核/独立 App **同一份**：Windows 的隐藏是一个文件
                        // 属性，只看点开头等于对 Windows 用户完全没生效。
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
            // ── 只读媒体探测 ──
            //
            // 这三条此前在插件里完全没有，于是：文件浏览器的试听点了没声、拖放预览
            // 拿不到时长、多音轨视频的音轨选择框永远不出现。它们都只读，判据见
            // `browser_media_path`。
            "read_audio_preview" => {
                let path =
                    self.browser_media_path(input["filePath"].as_str().ok_or("file missing")?)?;
                // 上限与独立 App 同量级：试听只需前几秒，一条 1 小时音轨整解会吃掉
                // 上 GB 内存。`maxFrames` 由前端给（缺省 10 秒 @48k）。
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
            // ── 目录导入的扫描 ──
            //
            // 【为什么准入必须是 `browser_path`】扫描会**递归枚举整个子树**并回报真实
            // 文件路径 —— 这正是只读探测不能放宽的那一半。授权根来自用户在原生选择器
            // 里显式选过的目录，与列表/写入同一条边界。
            //
            // 【为什么输出要过 `display_path`】`browser_path` 走 `canonicalize()`，路径
            // 因此带扩展长度前缀（`\\?\C:\…`）；而这些路径随后会被交回 REAPER 建 item。
            // 去掉前缀后与文件浏览器显示、与宿主选择器返回的形式一致。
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
            // ── 写操作 ──
            //
            // 【为什么插件里可以做】这些操作改的是**用户在文件浏览器里自己选中的
            // 素材目录**，不是宿主工程、也不是 ARA 授权范围。此前它们落到
            // "file browser operation unavailable"，于是浏览器里的"新建文件夹/
            // 重命名/删除"看起来能用、点了什么也不会发生。
            //
            // 边界仍是 `browser_path`：路径必须真实存在且落在用户显式选择过的根之内。
            // 新建目录的目标还不存在，所以校验的是**父目录** + 名字本身。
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
                    // 名字没变：当作成功（用户可能只改了大小写，Windows 上这两者相同）。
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
                // 缺省是**回收站**而不是永久删除：浏览器里删的是用户素材，不在本
                // 应用的撤销栈里，永久删除不可逆（前端 Shift+Delete 才传 permanent）。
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
                    // 目录本身直接打开；文件则打开它所在目录（够用且不需要
                    // `SHOpenFolderAndSelectItems` 的额外 COM 编排）。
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

/// 显示用路径：去掉 Windows 扩展长度前缀，与 `grant_browser_directory` 同一形式。
fn display_path(path: &Path) -> String {
    path.to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_owned()
}

/// 新建/重命名时对**单个名字**的收口。
///
/// 名字来自用户输入，最终会 `join` 到一个已授权目录上：路径分隔符、`.`/`..`
/// 都能让目标跳出该目录；Windows 保留字符在多数文件系统上非法。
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

/// 用系统默认程序打开一个文件（Windows）。
#[cfg(windows)]
fn open_with_default_app(path: &Path) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let operation = HSTRING::from("open");
    let target = HSTRING::from(path.to_string_lossy().as_ref());
    // SAFETY: 两个 HSTRING 在本调用期间存活；其余参数按文档传 NULL。
    let result = unsafe { ShellExecuteW(None, &operation, &target, None, None, SW_SHOWNORMAL) };
    // 微软文档：返回值 ≤ 32 表示失败（那是一个错误码而不是 HINSTANCE）。
    if result.0 as usize <= 32 {
        return Err(format!(
            "could not open the file (code {})",
            result.0 as usize
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn open_with_default_app(path: &Path) -> Result<(), String> {
    crate::editor::platform_services::open_with_default_app(path)
}

#[cfg(test)]
mod tests;

/// 原生真实文件夹选择器，不用选文件后取父目录，也不接受虚拟Shell位置。
///
/// 【为什么参数是 `NativeWindow`（`usize`）而不是 `HWND`】三个平台的句柄互不相干，
/// 而调用方是**平台无关**的 `gui/client.rs`。整数在平台实现内部再变回 `HWND` /
/// `NSView*` / `GtkWidget*` —— 那一步是唯一知道类型的地方。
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

/// 原生真实文件夹选择器（macOS / Linux）。
///
/// 【为什么这里也返回 `Ok(None)` 而不是错误】"用户取消"与"打不开对话框"是两件事：
/// 前者是正常操作，后者才是故障。此前两者都混在 `Err` 里，前端会把取消显示成红色错误。
#[cfg(not(windows))]
pub(super) fn pick_directory(
    _window: crate::editor::gui::NativeWindow,
) -> Result<Option<PathBuf>, String> {
    crate::editor::platform_services::pick_directory()
}

/// 原生"另存为"对话框（诊断导出用），与 [`pick_directory`] 同一套 COM 模式。
///
/// 【为什么不用 rfd】插件不引入 Tauri，而 `IFileSaveDialog` 就在同一个
/// `Win32_UI_Shell` 特性里 —— 只为弹一次窗多拉一个对话框库不值得。
/// 取消（`0x800704c7`）返回 `Ok(None)`，与文件夹选择器同一约定。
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
    // 【为什么空过滤器要显式拒绝】给系统一个空的 COMDLG_FILTERSPEC，它会静默退化成
    // 「所有文件」—— 那正是本次要修的症状（用户把 .zip 诊断包写成 .txt）。宁可在这里
    // 报一条可读的错误，也不要对话框看起来正常、实际没有任何约束。
    if !file_type.is_usable() {
        return Err("file dialog filter has no usable extension".into());
    }
    // 【为什么三个 HSTRING 必须活到 SetFileTypes 返回之后】PCWSTR 只是裸指针，
    // 与 pick_open_path 里那条注释同一条注意事项。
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
        // 【为什么此前没有这三行】另存为对话框只调了 SetFileName + SetDefaultExtension，
        // 于是类型下拉框是空的 —— 用户能选到的「所有文件」是唯一选项。同一个文件的
        // **打开**对话框一直是对的（见 pick_open_path），所以这不是平台限制。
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
            // 0x800704c7 = ERROR_CANCELLED。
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

/// macOS / Linux 的另存为对话框（`GtkFileChooserNative` / `NSSavePanel`）。
///
/// 取消返回 `Ok(None)`，与 Windows 同一约定（见 `platform_services` 的模块注释）。
#[cfg(not(windows))]
pub(super) fn pick_save_path(
    _window: crate::editor::gui::NativeWindow,
    file_name: &str,
    file_type: &hifishifter_kernel::file_types::FileType,
) -> Result<Option<PathBuf>, String> {
    crate::editor::platform_services::pick_save_path(file_name, file_type)
}

/// 原生"打开文件"对话框，带一条扩展名筛选（MIDI 导入用）。
///
/// 【为什么插件要自己弹窗】独立 App 用 `rfd` 弹同一个窗，而插件不引入 Tauri/rfd；
/// `IFileOpenDialog` 就在 [`pick_directory`] 已经在用的同一个 `Win32_UI_Shell`
/// 特性里。命令名与独立 App 相同（`open_midi_dialog`），前端不必按模式分支。
///
/// 取消（`0x800704c7`）返回 `Ok(None)`，与文件夹选择器、另存为对话框同一约定。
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
    // 两个 HSTRING 必须活到 SetFileTypes 返回之后 —— PCWSTR 只是裸指针。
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

/// macOS / Linux 的打开对话框，带一条扩展名筛选（MIDI 导入用）。
#[cfg(not(windows))]
pub(super) fn pick_open_path(
    _window: crate::editor::gui::NativeWindow,
    file_type: &hifishifter_kernel::file_types::FileType,
) -> Result<Option<PathBuf>, String> {
    crate::editor::platform_services::pick_open_path(file_type)
}

/// 在系统文件管理器中打开一个目录（Windows）。
///
/// 【为什么这不是"宿主限制"】插件**已经**在 REAPER 进程里开过原生文件夹选择器
/// （[`pick_directory`]，用的是同一个 `Win32_UI_Shell` 特性）。此前 Help 菜单只回报
/// 路径、不打开，理由写的是"不该在宿主进程里拉起外部程序" —— 那条策略与已经在跑的
/// 文件夹选择器自相矛盾，而且让用户不得不手抄路径。
///
/// 因此这里真的打开它；失败时调用方仍会把路径回报给用户（可选中、可复制）。
#[cfg(windows)]
pub(super) fn reveal_directory(path: &Path) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let operation = HSTRING::from("open");
    let target = HSTRING::from(path.to_string_lossy().as_ref());
    // SAFETY: 两个 HSTRING 在本调用期间存活；其余参数按文档传 NULL。
    let result = unsafe { ShellExecuteW(None, &operation, &target, None, None, SW_SHOWNORMAL) };
    // 微软文档：返回值 ≤ 32 表示失败（那是一个错误码而不是 HINSTANCE）。
    if result.0 as usize <= 32 {
        return Err(format!(
            "could not open the file manager (code {})",
            result.0 as usize
        ));
    }
    Ok(())
}

/// macOS / Linux：在系统文件管理器里显示这个目录。
#[cfg(not(windows))]
pub(super) fn reveal_directory(path: &Path) -> Result<(), String> {
    crate::editor::platform_services::reveal_directory(path)
}
