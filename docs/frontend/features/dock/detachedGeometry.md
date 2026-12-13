# detachedGeometry.ts

Source: `frontend/src/features/dock/detachedGeometry.ts`

Geometry conversion between a detached window and an "in-UI floating window".

## Why it is needed

A detached window is not "another copy of the position" but **another presentation** of the same floating window: when a floating window is detached, the window lands where it was (in-place conversion); when it is closed, the floating window inherits the window's position and size. The two coordinate systems differ:

- in-UI floating window: CSS pixels relative to the main window's **client area** (webview);
- detached window: screen coordinates (logical pixels), and the creation parameters `x/y` are the top-left of the **outer frame**, while `width/height` are the **client area** size (tauri side `inner_size(config.width, config.height)`).

So the conversion must explicitly carry the "client origin" and the "frame thickness": without the former the window ends up in a screen corner; without the latter every detach drifts by one title bar and every close shrinks it by one border (a ratchet effect).

Pure functions, no Tauri dependency — see the test of the same name.
