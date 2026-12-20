//! Shared native clipboard: app custom formats, text compatibility and contention retry,
//! without initializing a GUI runtime.
#[cfg(target_os = "linux")]
pub mod linux_clipboard;
pub mod midi_clipboard;
pub mod reaper_media;
pub mod system_clipboard;
pub mod vocalshifter;
pub use midi_clipboard::*;
pub use system_clipboard::*;
