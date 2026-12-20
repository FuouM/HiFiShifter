//! Disables WebView2's browser-level accelerator keys (Windows only).
//!
//! Design notes: docs/backend/src-tauri/webview2_accelerators.md

use tauri::WebviewWindow;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
use windows_core::Interface;

/// Disables the main window's WebView2 browser accelerator keys. Failure only logs a warning.
pub fn disable_browser_accelerator_keys(win: &WebviewWindow) {
    let dispatched = win.with_webview(|webview| {
        let outcome = (|| -> windows_core::Result<()> {
            let controller = webview.controller();
            // SAFETY: the COM calls run while the WebView2 controller is alive, and the
            // `with_webview` closure runs on the UI thread, as WebView2 requires.
            unsafe {
                let core = controller.CoreWebView2()?;
                let settings = core.Settings()?;
                let settings3: ICoreWebView2Settings3 = settings.cast()?;
                settings3.SetAreBrowserAcceleratorKeysEnabled(false)?;
            }
            Ok(())
        })();
        if let Err(err) = outcome {
            log::warn!("[webview2] failed to disable browser accelerator keys: {err}");
        } else {
            log::debug!(
                "[webview2] browser accelerator keys disabled (Ctrl+/- zoom, Ctrl+F, F5 etc. are handed back to the app)"
            );
        }
    });
    if let Err(err) = dispatched {
        log::warn!("[webview2] with_webview dispatch failed: {err}");
    }
}
