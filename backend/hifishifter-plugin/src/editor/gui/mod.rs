//! Embedded editor view: Policy / Port / Primitive layers, same shape as `host_key_relay`.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/gui/mod.md

pub(crate) mod client;
mod outbound;
mod port;
mod protocol;
mod unavailable;

#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(all(unix, not(target_os = "macos")))]
mod linux;

use std::rc::Rc;

// Periodic host-main-thread work is exposed through `editor::host_main_thread_tick`; each tick
// only runs `client::host_heartbeat`.
pub use port::{EditorHost, GuiFidelity, NativeWindow};

/// Creates an embedded view and wires JS messages to the Policy.
pub fn create_for(
    parent: NativeWindow,
    width: i32,
    height: i32,
    // Embeddable parent given? Linux: only `X11EmbedWindowID` embeds; always `true` elsewhere.
    embedded: bool,
    // Host `IPlugFrame*` (`0` = not given yet); only Linux uses it (`Linux::IRunLoop`).
    frame: usize,
    link: std::sync::Arc<crate::editor::routing::EditorLink>,
) -> Result<Rc<dyn EditorHost>, String> {
    #[cfg(windows)]
    {
        let _ = (embedded, frame);
        Ok(Rc::new(windows::WindowsHost::attach(
            parent, width, height, link,
        )?))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (embedded, frame);
        Ok(Rc::new(macos::MacHost::attach(
            parent, width, height, link,
        )?))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        linux::create(parent, width, height, embedded, frame, link)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (parent, width, height, embedded, frame, link);
        Err(unavailable::reason().to_owned())
    }
}

/// An established embedded editor view (format-agnostic; host UI thread only, not `Send`).
pub struct EditorView {
    host: Rc<dyn EditorHost>,
}

impl EditorView {
    pub fn resize(&self, width: i32, height: i32) -> Result<(), String> {
        self.host.resize(width, height)
    }

    pub fn focus(&self) -> Result<(), String> {
        self.host.focus()
    }

    /// The host "came back" beat; called from VST3 `onSize` / `onFocus` / `setFrame` and CLAP
    /// `set_size` (see the design notes).
    pub fn host_tick(&self) {
        self.host.host_tick();
    }

    pub fn fidelity(&self) -> &'static str {
        self.host.fidelity().as_str()
    }

    /// Tears down the native side. Re-entrant.
    pub fn close(&self) {
        self.host.close();
    }
}

/// Default editor window size (identical to the VST3 `ViewRect` default).
pub const EDITOR_DEFAULT_SIZE: (u32, u32) = (1100, 720);

/// Minimum editor window size.
pub const EDITOR_MIN_SIZE: (u32, u32) = (640, 400);

/// Maximum editor window size (sanity cap).
pub const EDITOR_MAX_SIZE: (u32, u32) = (16_384, 16_384);

/// Clamps a host-requested size to the legal range (shared by VST3 and CLAP).
pub fn clamp_editor_size(width: u32, height: u32) -> (u32, u32) {
    (
        width.clamp(EDITOR_MIN_SIZE.0, EDITOR_MAX_SIZE.0),
        height.clamp(EDITOR_MIN_SIZE.1, EDITOR_MAX_SIZE.1),
    )
}
pub const fn available() -> bool {
    cfg!(any(windows, unix))
}

pub fn unavailable_reason() -> &'static str {
    unavailable::reason()
}

/// Creates an embedded view in the host's parent window (the single entry for both formats).
///
/// `parent` is the opaque platform handle (`HWND`, `NSView*`, X11 Window). `embedded` / `frame`
/// only matter on Linux (see [`create_for`]); CLAP passes `0` for "no host run loop".
pub fn create_view(
    parent: usize,
    width: i32,
    height: i32,
    // Can the host handle embed the view? Windows, macOS and X11 yes; Wayland no.
    embedded: bool,
    link: std::sync::Arc<crate::editor::routing::EditorLink>,
) -> Result<EditorView, String> {
    Ok(EditorView {
        host: create_for(parent, width, height, embedded, 0, link)?,
    })
}

/// Pre-unload cleanup; `false` if anything is still alive (so `ExitDll` can refuse).
pub(crate) fn shutdown() -> bool {
    #[cfg(windows)]
    {
        windows::shutdown()
    }
    #[cfg(target_os = "macos")]
    {
        macos::shutdown()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        linux::shutdown()
    }
    #[cfg(not(any(windows, unix)))]
    {
        true
    }
}
