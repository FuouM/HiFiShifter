//! Port layer: two platform-independent traits and a capability self-report.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/gui/port.md
#![cfg_attr(windows, allow(dead_code))]

/// Platform handle of the editor view (`HWND`, `NSView*`, `GtkWidget*`); opaque integer.
pub type NativeWindow = usize;

/// What the platform says it can do (upper layers read this instead of using `cfg`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GuiFidelity {
    Embedded,
    /// Own top-level window only (Wayland, or GTK on a private thread): a degradation, because the
    /// pump is off the host UI thread and host Undo merges more coarsely.
    FloatingWindow,
    /// No GUI: the host shows an empty panel, the log has one reason.
    Unavailable(&'static str),
}

impl GuiFidelity {
    pub fn as_str(self) -> &'static str {
        match self {
            GuiFidelity::Embedded => "embedded",
            GuiFidelity::FloatingWindow => "floating-window",
            GuiFidelity::Unavailable(reason) => reason,
        }
    }
}

/// Hands one JSON message (already serialized) to the page.
pub(crate) trait EditorPort {
    /// Returns whether it was really delivered (`false` if not ready or failed).
    fn post_message(&self, text: &str) -> bool;

    /// Update the native window title without moving threads. Default: unsupported.
    fn set_title(&self, _title: &str) {}

    /// Platform-level error display.
    fn show_error(&self, text: &str);

    /// Tears down the native side. Must be re-entrant.
    fn close(&self);
}

/// View handle held by the host (`view.rs`); not `Send`.
pub trait EditorHost {
    fn fidelity(&self) -> GuiFidelity;

    /// View size changed (macOS converts physical pixels to logical points).
    fn resize(&self, width: i32, height: i32) -> Result<(), String>;

    fn focus(&self) -> Result<(), String>;

    /// Shared edit key (Ctrl+C/X/V/Z/Y) from the host; returns whether it was consumed.
    fn forward_edit_key(&self, key: char, mods: i16, down: bool) -> bool;

    /// Host-side 20 ms catch-up when the pump is not on the host thread (see `GuiFidelity`).
    fn host_tick(&self);

    /// Closes the window; re-entrant.
    fn close(&self);
}
