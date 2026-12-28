//! Registers the models of the shared library or bundle; plugin start-up does not copy the model
//! library.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/resources.md
use std::path::PathBuf;
/// Registers models once; no inference device is initialized and no user file or system path is
/// changed.
pub(crate) fn initialize_models() {
    // Intra-op threads per ONNX session default to 2 (not 4); `HIFISHIFTER_ORT_THREADS` raises it
    // for troubleshooting (see the design notes).
    hifishifter_kernel::vocoder_ort_session::set_host_thread_budget(
        std::env::var("HIFISHIFTER_ORT_THREADS")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .map_or(2, |value| value.clamp(1, 8)),
    );
    use std::sync::atomic::{AtomicBool, Ordering};
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    static REGISTERING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if REGISTERED.load(Ordering::Acquire) {
        return;
    }
    let Ok(_registration) = REGISTERING.try_lock() else {
        return;
    };
    if REGISTERED.load(Ordering::Acquire) {
        return;
    }
    let _startup_span = crate::startup::Span::new("models.register", 0, 0);
    // FCPE also warms up asynchronously; its late threads, like WebView callbacks, must not
    // enter an unloaded DLL.
    #[cfg(all(windows, not(test)))]
    if let Err(error) = pin_analysis_code() {
        crate::log_line(&format!("Plugin module pin failed: {error}"));
        return;
    }
    let Ok(directory) = model_directory() else {
        crate::log_line(
            "Plugin model directory unavailable; pitch analysis and vocoder are unavailable",
        );
        return;
    };
    match hifishifter_kernel::model_store::resolve_and_register_without_publish(&directory) {
        // The kernel supplies the origin description (source, directory, version, freshly
        // published): App and plugin log lines must look alike.
        Ok(origin) => {
            REGISTERED.store(true, Ordering::Release);
            crate::log_line(&format!("models: {}", origin.describe()));
        }
        // Unavailable models must not stop the plugin window: editing and UI work, inference
        // operations report their own errors.
        Err(error) => crate::log_line(&format!("models unavailable: {error}")),
    }
}
/// Pins this engine until REAPER exits; no UI/instance worker is kept and no hot update while
/// running.
#[cfg(all(windows, not(test)))]
pub(crate) fn pin_analysis_code() -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::*;
    static PIN: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    PIN.get_or_init(|| {
        let mut module = HMODULE::default();
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                PCWSTR(initialize_models as *const () as *const u16),
                &mut module,
            )
        }
        .map_err(|e| e.to_string())
    })
    .clone()
}
/// Load path of this module's binary (Windows `GetModuleFileNameW`, Unix `dladdr`); input of the
/// resource root and WebView profile lookup. Public because the format shell crates need to know
/// where they are (see the design notes).
pub fn module_path() -> Result<PathBuf, String> {
    #[cfg(all(windows, not(test)))]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::System::LibraryLoader::*;
        let mut module = HMODULE::default();
        unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(initialize_models as *const () as *const u16),
                &mut module,
            )
        }
        .map_err(|e| e.to_string())?;
        let mut name = vec![0_u16; 32768];
        let count = unsafe { GetModuleFileNameW(Some(module), &mut name) } as usize;
        if count == 0 || count >= name.len() {
            return Err("plugin module path unavailable".into());
        }
        Ok(PathBuf::from(String::from_utf16_lossy(&name[..count])))
    }
    #[cfg(all(unix, not(test)))]
    {
        use std::ffi::CStr;
        let mut info = std::mem::MaybeUninit::<libc::Dl_info>::uninit();
        // SAFETY: dladdr writes only its own out parameter; the address is a function in this
        // crate, so it lies in this module's mapped range.
        let found = unsafe {
            libc::dladdr(
                initialize_models as *const () as *const libc::c_void,
                info.as_mut_ptr(),
            )
        };
        if found == 0 {
            return Err("plugin module path unavailable".into());
        }
        // SAFETY: with found != 0 dladdr has initialized info.
        let info = unsafe { info.assume_init() };
        if info.dli_fname.is_null() {
            return Err("plugin module path unavailable".into());
        }
        // SAFETY: dli_fname points to a NUL-terminated string inside dladdr.
        Ok(PathBuf::from(
            unsafe { CStr::from_ptr(info.dli_fname) }
                .to_string_lossy()
                .into_owned(),
        ))
    }
    #[cfg(test)]
    {
        Ok(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../target/debug/hifishifter_plugin.dll"),
        )
    }
}

/// Model manifest directory (`<resource root>/models`); the resource root is resolved by
/// `hifishifter_plugin_core::resource_root` only (see the design notes).
fn model_directory() -> Result<PathBuf, String> {
    #[cfg(test)]
    {
        Ok(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../src-tauri/resources/models"))
    }
    #[cfg(not(test))]
    {
        hifishifter_plugin_core::resource_root::models_dir()
    }
}

/// Frontend build directory (`<resource root>/frontend`). The `HIFISHIFTER_PLUGIN_EDITOR_ASSETS`
/// override accepts absolute paths only (logic in `resource_root::editor_override`, shared by both
/// formats).
pub(crate) fn frontend_directory() -> Result<PathBuf, String> {
    #[cfg(test)]
    {
        if let Some(path) = std::env::var_os("HIFISHIFTER_PLUGIN_EDITOR_ASSETS") {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err("editor asset override must be absolute".into());
            }
            let path = path.canonicalize().map_err(|e| e.to_string())?;
            if !path.join("plugin.html").is_file() {
                return Err("editor plugin.html missing".into());
            }
            return Ok(path);
        }
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../Resources/frontend");
        if !folder.join("plugin.html").is_file() {
            return Err(format!(
                "plugin frontend assets missing: {}",
                folder.display()
            ));
        }
        Ok(folder)
    }
    #[cfg(not(test))]
    {
        hifishifter_plugin_core::resource_root::frontend_dir()
    }
}

/// Logs once which frontend directory was resolved, so an install check can tell without opening
/// the editor.
pub(crate) fn log_frontend_directory_once() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if LOGGED.swap(true, Ordering::AcqRel) {
        return;
    }
    match frontend_directory() {
        Ok(path) => crate::log_line(&format!("frontend: {}", path.display())),
        Err(error) => crate::log_line(&format!("frontend unavailable: {error}")),
    }
}
