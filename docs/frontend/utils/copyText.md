# copyText.ts

Source: `frontend/src/utils/copyText.ts`

Writes plain text to the system clipboard.

## Why the native channel comes first

`navigator.clipboard.writeText` needs transient user activation and clipboard permission. "Copy path / copy link" comes after a dynamic import + several IPCs, and the gesture has long expired; Tauri's custom protocol and WebView2 also do not guarantee granting the permission. The native channel needs no gesture, avoiding silent copy failure.

`write_clipboard_text` goes through the native implementation of `hifishifter-clipboard`: it needs no gesture, and on Windows shares `CLIPBOARD_LOCK` with an `OpenClipboard` retry with real-sleep backoff — when an external program briefly holds it exclusively, it automatically succeeds after at most about 800ms; macOS/Linux write plain text in the same session.

## Why two levels of browser fallback are kept

It must still work in a pure-browser preview (no App / plugin host) and in the startup race where `__TAURI__` has not yet been injected; `execCommand("copy")` is the last permission-free road in a secure context. The structured-object clipboard still goes through `utils/systemClipboard.ts`, the two not interfering: both share the same process lock in the backend.

@returns whether the write succeeded. Failure does not throw — callers usually just want to ignore it silently.
