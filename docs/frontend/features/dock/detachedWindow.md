# detachedWindow.ts

Source: `frontend/src/features/dock/detachedWindow.ts`

Lifecycle management of detached windows (moving a form out of the main window).

## Why it is feasible

The ability to create a second webview already exists and is in use in this project — the appearance settings window is an independent window built by the frontend with `new WebviewWindow(...)` (separate Vite entry + separate JS context), and `capabilities/default.json` already allows `core:webview:allow-create-webview-window`. So no Rust-side change is needed here.

## Cost and boundary

A detached window is **another JS context**: the panel must be remounted there, and state must be synchronized across windows (see `detachBridge`). So only panels that declare `detachable` are detached (the timeline carries a WebGL context and waveform cache and is still not in the detachable list; the parameter editor has been opt-in detachable since 35db0a1b4).

## Failure degrades

Any failing step (permission, platform limit, label conflict) returns the failure reason, and the caller falls back to an in-process floating window — the user never loses the panel because "the window did not open".
