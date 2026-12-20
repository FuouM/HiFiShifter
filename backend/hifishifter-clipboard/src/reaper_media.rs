//! 系统剪贴板里的 "REAPERMedia"（REAPER 复制 media item 时写入的私有格式）。
//!
//! 【为什么在共享剪贴板 crate 里】与 `midi_clipboard` 同理：平台格式名与平台分支只能有
//! 一份。独立 App 的「粘贴 REAPER 片段」经由这里读取，App 侧不再直接调用任何平台剪贴板 API。
//!
//! 平台格式名：
//! - Windows：注册格式 `REAPERMedia`；
//! - macOS：NSPasteboard 类型 `REAPERMedia`；
//! - Linux：REAPER 用 `application/swell-REAPERMedia`，旧版短名作回退。

/// Windows：通过 clipboard-win 读取自定义格式 "REAPERMedia"。
#[cfg(target_os = "windows")]
pub fn read_reaper_media() -> Result<Vec<u8>, String> {
    use clipboard_win::{raw, register_format};

    let format = register_format(crate::system_clipboard::REAPER_MEDIA_FORMAT)
        .ok_or_else(|| "clipboard_format_not_found".to_string())?;

    crate::system_clipboard::clipboard_session(|_clip| {
        let size = raw::size(format.get()).ok_or_else(|| "clipboard_empty".to_string())?;

        let mut buf = vec![0u8; size.get()];
        let bytes_read = raw::get(format.get(), &mut buf)
            .map_err(|e| format!("clipboard_read_failed: {}", e))?;

        buf.truncate(bytes_read);
        Ok(buf)
    })
}

/// macOS：通过 NSPasteboard 读取自定义类型 "REAPERMedia"。
#[cfg(target_os = "macos")]
pub fn read_reaper_media() -> Result<Vec<u8>, String> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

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
    // Objective-C 消息可能返回 nil（如数据被外部释放），
    // 对 null 指针调用 from_raw_parts 是未定义行为，必须先判空。
    if ptr.is_null() {
        return Err("clipboard_data_unavailable".to_string());
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    Ok(bytes.to_vec())
}

/// Linux：通过 wl-paste (Wayland) 或 xclip (X11) 读取 REAPERMedia。
/// 优先读取 REAPER Linux 使用的 `application/swell-REAPERMedia`，
/// 同时保留旧版短目标 `REAPERMedia`。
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

/// 其余平台没有系统剪贴板实现。
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn read_reaper_media() -> Result<Vec<u8>, String> {
    Err("clipboard_unsupported_platform".to_string())
}
