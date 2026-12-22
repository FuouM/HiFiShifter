# window.rs

Source: `backend/src-tauri/src/platform/window.rs`

Main-window shape settings. Why a separate module: a desktop window has a whole set of semantics
the user can manipulate: restoring the last position and size, remembering maximized/fullscreen,
multi-monitor visibility checks, resizing. None of these hold on mobile: the system provides the
window, its size changes with rotation, and a position does not exist. Scattered through the
setup in `lib.rs`, these differences would become a chain of `if !mobile` wrapping 300 lines of
window-restore logic. Collected here, `lib.rs` only asks [`supports_window_state`].

## `supports_window_state`

Why it must be false on mobile: window geometry is decided by the system there, and `set_size` /
`set_position` are either ignored or cause odd behaviour in multi-window (split-screen) states.
More importantly, the restore logic contains an "intersect with the monitors" algorithm; mobile
has no enumerable monitors, so it would degrade to "centre", i.e. a pointless window operation on
every cold start.

## `prepare_main_window`

Why the mobile branch does almost nothing: `tauri` does not compile `set_fullscreen` and
`maximize` at all on mobile targets (they are `#[cfg(desktop)]`), so "mobile has no fullscreen
concept" is expressed by the upstream API surface itself. Window size and position are also
decided by the system, and `set_resizable` is meaningless there. One log line remains so that
"who owns the window geometry" is traceable when a user reports a problem.

## `apply_window_mode`

Why it must live in the convergence layer: `set_fullscreen` and `maximize` do not exist on mobile
targets while `is_fullscreen` does; upstream offers no "calls are ignored on mobile" fallback, so
the code must fork at **compile time**. Leaving the fork in `lib.rs` would be a platform check in
business code (see the three disciplines in the `platform` module), hence it lives here.

On mobile the function is a no-op: the window is always full-screen and system-placed, with no
"maximized" state. Callers pass the restored booleans as usual and need not know that these APIs
do not exist on mobile.

## `install_app_menu`

The `macos_menu` module is itself `#[cfg(target_os = "macos")]`; a call site left in `lib.rs`
would add one more platform check to business code. The check is inside the convergence layer, so
callers are platform-agnostic, and adding a platform means changing only this place.

## `configure_main_webview`

WebView2 handles keys such as Ctrl+Plus/Minus, Ctrl+F and F5 as **browser accelerators**; they
are not delivered to the page as cancellable keydown events, so the `Ctrl+=` / `Ctrl+-`
parameter-line nudging would be eaten by page zoom. wry offers
`with_browser_accelerator_keys(false)`, but Tauri 2's builder does not pass it through, so it can
only be set after window creation via `with_webview` (see `webview2_accelerators.rs`).
