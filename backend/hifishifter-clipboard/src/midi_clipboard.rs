//! "Standard MIDI File" on the system clipboard (the format REAPER writes for MIDI items).
//!
//! Design notes: docs/backend/hifishifter-clipboard/midi_clipboard.md

/// Windows registered format name; the macOS pasteboard type name is identical.
pub const STANDARD_MIDI_FILE_FORMAT: &str = "Standard MIDI File";

/// Reads the "Standard MIDI File" bytes; `Err("midi_clipboard_empty")` means no such format
/// (not a failure).
#[cfg(target_os = "windows")]
pub fn read_standard_midi_file() -> Result<Vec<u8>, String> {
    use clipboard_win::{raw, register_format};

    let format = register_format(STANDARD_MIDI_FILE_FORMAT)
        .ok_or_else(|| "midi_clipboard_format_not_found".to_string())?;

    crate::system_clipboard::clipboard_session(|_clip| {
        let size = raw::size(format.get()).ok_or_else(|| "midi_clipboard_empty".to_string())?;
        // The owner declares the size: over the limit counts as "no MIDI" (an allocation
        // failure aborts the host; see `system_clipboard::MAX_CLIPBOARD_BYTES`).
        if size.get() > crate::system_clipboard::MAX_CLIPBOARD_BYTES {
            log::warn!(
                "[clipboard] refusing a {}-byte Standard MIDI File (limit {})",
                size.get(),
                crate::system_clipboard::MAX_CLIPBOARD_BYTES
            );
            return Err("midi_clipboard_empty".to_string());
        }

        let mut buf = vec![0u8; size.get()];
        let bytes_read = raw::get(format.get(), &mut buf)
            .map_err(|e| format!("midi_clipboard_read_failed: {}", e))?;

        buf.truncate(bytes_read);
        Ok(buf)
    })
}

/// macOS: reads the custom type "Standard MIDI File" through NSPasteboard.
#[cfg(target_os = "macos")]
pub fn read_standard_midi_file() -> Result<Vec<u8>, String> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

    // Hold the SAME lock as the write path (clearContents + setData is not atomic).
    let _guard = crate::system_clipboard::CLIPBOARD_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let pasteboard = NSPasteboard::generalPasteboard();
    let pb_type = NSString::from_str(STANDARD_MIDI_FILE_FORMAT);

    let data = pasteboard
        .dataForType(&pb_type)
        .ok_or_else(|| "midi_clipboard_empty".to_string())?;

    let len = data.length();
    if len == 0 {
        return Err("midi_clipboard_empty".to_string());
    }
    use objc2::msg_send;
    use std::ffi::c_void;
    let raw_ptr: *const c_void = unsafe { msg_send![&*data, bytes] };
    let ptr = raw_ptr as *const u8;
    // The message may return nil; from_raw_parts on null is UB.
    if ptr.is_null() {
        return Err("clipboard_data_unavailable".to_string());
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    Ok(bytes.to_vec())
}

/// Linux: reads via wl-paste (Wayland) or xclip (X11); the SWELL target first, then the
/// legacy short target.
#[cfg(target_os = "linux")]
pub fn read_standard_midi_file() -> Result<Vec<u8>, String> {
    use std::process::Command;

    let is_wayland = crate::linux_clipboard::is_wayland_session();
    let targets = [
        crate::linux_clipboard::STANDARD_MIDI_FILE_LINUX_FORMAT,
        crate::linux_clipboard::STANDARD_MIDI_FILE_LEGACY_FORMAT,
    ];

    for target in targets {
        let output = if is_wayland {
            Command::new("wl-paste").args(["--type", target]).output()
        } else {
            Command::new("xclip")
                .args(["-selection", "clipboard", "-target", target, "-o"])
                .output()
        };

        match output {
            Err(error) => {
                let tool = if is_wayland { "wl-paste" } else { "xclip" };
                return Err(format!(
                    "midi_clipboard_read_failed: failed to run {}: {}",
                    tool, error
                ));
            }
            Ok(output) if output.status.success() && !output.stdout.is_empty() => {
                return Ok(output.stdout);
            }
            Ok(_) => continue,
        }
    }

    Err("midi_clipboard_empty".to_string())
}

/// Fallback for unsupported platforms.
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn read_standard_midi_file() -> Result<Vec<u8>, String> {
    Err("clipboard_unsupported_platform".to_string())
}

// Write

/// Writes a Standard MIDI File to the system clipboard, replacing the whole logical
/// clipboard (no text summary is attached; only the MIDI format is published).
#[cfg(target_os = "windows")]
pub fn write_standard_midi_file(bytes: &[u8]) -> Result<(), String> {
    use clipboard_win::{raw, register_format};

    let format = register_format(STANDARD_MIDI_FILE_FORMAT)
        .ok_or_else(|| "midi_clipboard_format_not_found".to_string())?;

    // Same lock and backoff retry as `system_clipboard::write_contents`.
    crate::system_clipboard::clipboard_session(|_clip| {
        raw::empty().map_err(|e| format!("clipboard_empty_failed: {}", e))?;
        raw::set_without_clear(format.get(), bytes)
            .map_err(|e| format!("midi_clipboard_write_failed: {}", e))
    })?;
    crate::system_clipboard::invalidate_clipboard_cache();
    Ok(())
}

/// macOS: writes the custom type "Standard MIDI File" through NSPasteboard.
#[cfg(target_os = "macos")]
pub fn write_standard_midi_file(bytes: &[u8]) -> Result<(), String> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::{NSData, NSString};

    // Same lock as the read path (clearContents + setData is not atomic).
    let _guard = crate::system_clipboard::CLIPBOARD_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let pasteboard = NSPasteboard::generalPasteboard();
    let _ = pasteboard.clearContents();
    let data = NSData::with_bytes(bytes);
    let pb_type = NSString::from_str(STANDARD_MIDI_FILE_FORMAT);
    if !pasteboard.setData_forType(Some(&data), &pb_type) {
        return Err("midi_clipboard_write_failed".to_string());
    }
    crate::system_clipboard::invalidate_clipboard_cache();
    Ok(())
}

/// Linux: publishes the SWELL MIME name and the legacy short name in one ownership session.
#[cfg(target_os = "linux")]
pub fn write_standard_midi_file(bytes: &[u8]) -> Result<(), String> {
    crate::linux_clipboard::write_multi(&[
        (
            crate::linux_clipboard::STANDARD_MIDI_FILE_LINUX_FORMAT,
            bytes,
        ),
        (
            crate::linux_clipboard::STANDARD_MIDI_FILE_LEGACY_FORMAT,
            bytes,
        ),
    ])
}

/// Fallback for unsupported platforms.
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn write_standard_midi_file(_bytes: &[u8]) -> Result<(), String> {
    Err("clipboard_unsupported_platform".to_string())
}
