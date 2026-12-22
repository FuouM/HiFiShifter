# webview2_accelerators.rs

Source: `backend/src-tauri/src/webview2_accelerators.rs`

Disables WebView2's browser-level accelerator keys (Windows only).

## Why the accelerators must be disabled

By default WebView2 treats a set of keys as browser accelerators
(`ICoreWebView2Settings3::AreBrowserAcceleratorKeysEnabled`, default TRUE): Ctrl+Plus /
Ctrl+Minus (page zoom), Ctrl+F (find), Ctrl+P (print), Ctrl+R / F5 (reload) and so on. These keys
are not delivered to the page as cancellable `keydown` events; the browser behaviour takes effect
directly and pre-empts the app's own shortcuts (for example the Ctrl+= / Ctrl+- parameter-line
nudging is eaten by page zoom).

wry offers `with_browser_accelerator_keys(false)`, but Tauri 2's `WebviewWindowBuilder` does not
pass the option through. So after the window is created, the WebView2 controller is fetched via
`with_webview` and the setting is set to FALSE (the same approach as wry, effective before the
first navigation). The keys are then delivered to the page as ordinary input and handled by the
frontend's global keydown routing (`useKeybindings`).
