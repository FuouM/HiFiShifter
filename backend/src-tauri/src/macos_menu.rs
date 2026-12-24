//! Native macOS menu: only the App and minimal Edit standard roles.
//!
//! The full project menu is the in-window React MenuBar; no project commands are duplicated
//! here. Without the Tauri default menu, Cmd+Q / Hide / About and text-field copy/paste
//! still need these standard roles.
//!
//! "Uninstall HiFiShifter..." is the smallest system-level uninstall entry: it stays findable
//! after the download is gone. It only hands /Applications/Uninstall HiFiShifter.app to Launch
//! Services; that app (and its uninstall.sh) does the removal.

use tauri::menu::{Menu, MenuBuilder, MenuItem, SubmenuBuilder};
use tauri::{AppHandle, Runtime};

/// Top-level roles allowed in the native menu (test list).
pub(crate) const NATIVE_TOP_LEVEL_ROLES: &[&str] = &["app", "edit"];

/// App 菜单里打开 Uninstall HiFiShifter.app 的项。
pub(crate) const UNINSTALL_MENU_ID: &str = "uninstall";

pub(crate) fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let uninstall = MenuItem::with_id(
        app,
        UNINSTALL_MENU_ID,
        "Uninstall HiFiShifter...",
        true,
        None::<&str>,
    )?;
    let app_menu = SubmenuBuilder::new(app, "HiFiShifter")
        .about(None)
        .item(&uninstall)
        .separator()
        .services()
        .separator()
        .hide()
        .hide_others()
        .separator()
        .quit()
        .build()?;
    let edit_menu = SubmenuBuilder::new(app, "Edit")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    MenuBuilder::new(app)
        .item(&app_menu)
        .item(&edit_menu)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_menu_contains_only_app_and_edit_roles() {
        assert_eq!(NATIVE_TOP_LEVEL_ROLES, &["app", "edit"]);
        for forbidden in ["file", "view", "window", "help", "track", "options"] {
            assert!(!NATIVE_TOP_LEVEL_ROLES.contains(&forbidden));
        }
    }
}
