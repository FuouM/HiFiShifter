# linux_desktop.rs

Source: `backend/src-tauri/src/linux_desktop.rs`

Pre-launch preparation of the Linux desktop session: escape switches, session diagnostics
and an EGL pre-check.

## Why it exists

Startup failures on Linux almost never leave a trace. WebKitGTK aborts when EGL
initialisation fails (it prints `Could not create default EGL display:
EGL_BAD_PARAMETER. Aborting...` and is gone), and the user sees "double-click does
nothing". Such failures mostly depend on which backend is running and which `libEGL` was
loaded, which is exactly the information the logs never had. The 0.1.0-beta.13 user report
(Arch/CachyOS + AMD RX560) went exactly like this: the cause was only found after the user
tried `LD_PRELOAD` variants in a terminal and landed on the Wayland library.

The module therefore does three non-invasive things:

1. Translate two escape switches into environment variables GTK / WebKit understand:
   - `HIFISHIFTER_GDK_BACKEND=x11|wayland` overrides the `GDK_BACKEND=x11` baked into
     the AppImage (which forces Wayland sessions through XWayland);
   - `HIFISHIFTER_SAFE_GL=1` disables the WebKit compositor and forces software GL, to
     "get the UI up first" when the GPU driver is broken.
2. Log one session summary line at startup (backend, DISPLAY, WAYLAND_DISPLAY, whether
   AppImage). The next "won't start" report can be narrowed to backend/driver by this line.
3. Pre-check EGL: log one Info line when vendor/version are available; otherwise log a
   Warn with the `HIFISHIFTER_SAFE_GL=1` hint; if even `libEGL.so.1` cannot be loaded
   (WebKit would certainly abort), downgrade to software compositing so the UI can appear.

## Why the pre-check does not dlclose

WebKit uses the same library right after the probe; unloading and reloading would only
churn Mesa's global state for no gain. The `EGLDisplay` created by the probe also stays
alive: it is equivalent to WebKit's own surfaceless path, and repeated initialisation is
idempotent.
