//! "REAPERMedia" on the system clipboard (the private format REAPER writes for media items).
//!
//! Design notes: docs/backend/hifishifter-clipboard/reaper_media.md

/// Windows: reads the custom format "REAPERMedia" through clipboard-win.
#[cfg(target_os = "windows")]
pub fn read_reaper_media() -> Result<Vec<u8>, String> {
    use clipboard_win::{raw, register_format};

    let format = register_format(crate::system_clipboard::REAPER_MEDIA_FORMAT)
        .ok_or_else(|| "clipboard_format_not_found".to_string())?;

    crate::system_clipboard::clipboard_session(|_clip| {
        let size = raw::size(format.get()).ok_or_else(|| "clipboard_empty".to_string())?;
        // The owner declares the size: over the limit counts as "no media" (an allocation
        // failure aborts the host; see `system_clipboard::MAX_CLIPBOARD_BYTES`).
        if size.get() > crate::system_clipboard::MAX_CLIPBOARD_BYTES {
            log::warn!(
                "[clipboard] refusing a {}-byte REAPERMedia payload (limit {})",
                size.get(),
                crate::system_clipboard::MAX_CLIPBOARD_BYTES
            );
            return Err("clipboard_empty".to_string());
        }

        let mut buf = vec![0u8; size.get()];
        let bytes_read = raw::get(format.get(), &mut buf)
            .map_err(|e| format!("clipboard_read_failed: {}", e))?;

        buf.truncate(bytes_read);
        Ok(buf)
    })
}

/// macOS: reads the custom type "REAPERMedia" through NSPasteboard.
#[cfg(target_os = "macos")]
pub fn read_reaper_media() -> Result<Vec<u8>, String> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

    // Hold the SAME lock as the write paths (clearContents + setData is not atomic).
    let _guard = crate::system_clipboard::CLIPBOARD_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let pasteboard = NSPasteboard::generalPasteboard();
    let pb_type = NSString::from_str(crate::system_clipboard::REAPER_MEDIA_FORMAT);

    let data = pasteboard
        .dataForType(&pb_type)
        .ok_or_else(|| "clipboard_empty".to_string())?;

    let len = data.length();
    if len == 0 {
        return Err("clipboard_empty".to_string());
    }
    use objc2::msg_send;
    use std::ffi::c_void;
    // `Retained<NSData>` does not implement `MessageReceiver`; take a reference
    // to the underlying object so `msg_send!` accepts it (e.g. `&T`).
    let raw_ptr: *const c_void = unsafe { msg_send![&*data, bytes] };
    let ptr = raw_ptr as *const u8;
    // The Objective-C message may return nil (e.g. data released externally);
    // from_raw_parts on a null pointer is UB, so check first.
    if ptr.is_null() {
        return Err("clipboard_data_unavailable".to_string());
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    Ok(bytes.to_vec())
}

/// Linux: reads REAPERMedia through wl-paste (Wayland) or xclip (X11).
/// Prefers REAPER's `application/swell-REAPERMedia`, with the legacy short target
/// `REAPERMedia` as fallback.
#[cfg(target_os = "linux")]
pub fn read_reaper_media() -> Result<Vec<u8>, String> {
    use std::process::Command;

    let is_wayland = crate::linux_clipboard::is_wayland_session();
    let targets = [
        crate::linux_clipboard::REAPER_MEDIA_LINUX_FORMAT,
        crate::linux_clipboard::REAPER_MEDIA_LEGACY_FORMAT,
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
                    "clipboard_read_failed: failed to run {}: {}",
                    tool, error
                ));
            }
            Ok(output) if output.status.success() && !output.stdout.is_empty() => {
                return Ok(output.stdout);
            }
            Ok(_) => continue,
        }
    }

    Err("clipboard_empty".to_string())
}

/// No system clipboard implementation on other platforms.
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn read_reaper_media() -> Result<Vec<u8>, String> {
    Err("clipboard_unsupported_platform".to_string())
}
