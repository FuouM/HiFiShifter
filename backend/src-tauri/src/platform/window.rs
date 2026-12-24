//! Main-window shape settings (desktop vs mobile).
//!
//! Design notes: docs/backend/src-tauri/platform/window.md

/// Whether the main window restores its last geometry (false on mobile: the system owns it).
pub fn supports_window_state() -> bool {
    !crate::platform::is_mobile()
}

/// Whether the user can resize the window (decides if the frontend renders drag edges).
pub fn resizable() -> bool {
    !crate::platform::is_mobile()
}

/// Startup window preparation; the mobile branch only logs that the system owns the geometry.
pub fn prepare_main_window(_app: &tauri::AppHandle) {
    if crate::platform::is_mobile() {
        log::debug!("[window] mobile surface: window geometry is owned by the system");
    }
}

/// Applies the restored window mode bits (fullscreen / maximized / normal).
/// The `cfg(desktop)` split lives here because the APIs do not exist on mobile targets.
pub fn apply_window_mode(window: &tauri::WebviewWindow, fullscreen: bool, maximized: bool) {
    #[cfg(desktop)]
    {
        if fullscreen {
            let _ = window.set_fullscreen(true);
        } else if maximized {
            let _ = window.maximize();
        } else {
            let _ = window.set_fullscreen(false);
        }
    }
    #[cfg(not(desktop))]
    {
        // No-op on mobile: windows are always full-screen and system-placed.
        let _ = (window, fullscreen, maximized);
    }
}

// ── App menu and WebView accelerator keys ────────────────────────────────────

/// Whether the app builds its own menu (macOS only; other platforms leave it to Tauri).
pub fn uses_custom_app_menu() -> bool {
    #[cfg(target_os = "macos")]
    {
        true
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Installs the app menu; the platform check lives here so callers stay platform-agnostic.
pub fn install_app_menu(app: &tauri::App) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let menu = crate::macos_menu::build(app.handle())?;
        app.set_menu(menu)?;
        app.on_menu_event(|_app, event| {
            if event.id() == crate::macos_menu::UNINSTALL_MENU_ID {
                // [为什么只 warn] 旧版本可能还没有 Uninstall HiFiShifter.app；这个菜单项是
                // 附加入口，打开失败不该影响主窗口。
                if let Err(error) = std::process::Command::new("/usr/bin/open")
                    .arg("/Applications/Uninstall HiFiShifter.app")
                    .spawn()
                {
                    log::warn!("[menu] could not open Uninstall HiFiShifter.app: {error}");
                }
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
    }
    Ok(())
}

/// Host-level settings for the main WebView (disables WebView2 browser accelerators on Windows).
pub fn configure_main_webview(window: &tauri::WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        crate::webview2_accelerators::disable_browser_accelerator_keys(window);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
    }
}
