//! Native system clipboard transport for HiFiShifter object data (app and plugin share it).
//!
//! Design notes: docs/backend/hifishifter-clipboard/system_clipboard.md

// base64 follows the same cfg as `decode_text_envelope`, its only user.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use base64::Engine;
use std::sync::Mutex;

pub const OBJECT_FORMAT: &str = "application/x-hifishifter-object";
#[cfg(not(target_os = "linux"))]
pub const REAPER_MEDIA_FORMAT: &str = "REAPERMedia";
#[cfg(not(any(target_os = "android", target_os = "ios")))]
const TEXT_PREFIX: &str = "HIFISHIFTER_CLIPBOARD_V1:";

/// Upper bound for a plain-text clipboard payload (1 MiB).
pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 1024 * 1024;

/// Validate a plain-text clipboard payload; `Err` is a stable machine-readable code.
pub fn validate_clipboard_text(text: &str) -> Result<(), &'static str> {
    if text.is_empty() {
        return Err("empty clipboard text");
    }
    if text.len() > MAX_CLIPBOARD_TEXT_BYTES {
        return Err("clipboard text too large");
    }
    Ok(())
}

/// Serializes every clipboard access in this process (a second `OpenClipboard` fails even
/// within one process). Held only around the raw session, never during encode/decode.
/// `pub(crate)` so `midi_clipboard`'s macOS reader takes the SAME lock.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) static CLIPBOARD_LOCK: Mutex<()> = Mutex::new(());

/// Retry with growing real sleeps; `clipboard-win`'s `new_attempts` waits virtually no time.
#[cfg(target_os = "windows")]
const OPEN_RETRIES: u32 = 12;
#[cfg(target_os = "windows")]
const OPEN_RETRY_BASE_MS: u64 = 25;
#[cfg(target_os = "windows")]
const OPEN_RETRY_MAX_MS: u64 = 150;
/// Whole write sessions (open, empty, set) are retried as one atomic unit.
#[cfg(target_os = "windows")]
const WRITE_SESSION_ATTEMPTS: u32 = 3;

// Only the read paths decode the envelope.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn decode_text_envelope(text: &str) -> Option<Vec<u8>> {
    let body = text.strip_prefix(TEXT_PREFIX)?;
    base64::engine::general_purpose::STANDARD.decode(body).ok()
}

// Shared open/backoff helpers (Windows)

#[cfg(target_os = "windows")]
fn sleep_backoff(attempt: u32) {
    let ms = (OPEN_RETRY_BASE_MS << attempt.min(5)).min(OPEN_RETRY_MAX_MS);
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// Opens the clipboard with real backoff; worst case about 800 ms before failing.
#[cfg(target_os = "windows")]
fn open_clipboard_with_retry() -> Result<clipboard_win::Clipboard, String> {
    use clipboard_win::Clipboard;
    let mut last_error: Option<String> = None;
    for attempt in 0..OPEN_RETRIES {
        match Clipboard::new() {
            Ok(clip) => return Ok(clip),
            Err(error) => last_error = Some(format!("{}", error)),
        }
        if attempt + 1 < OPEN_RETRIES {
            sleep_backoff(attempt);
        }
    }
    Err(format!(
        "clipboard_open_failed: {}",
        last_error.unwrap_or_default()
    ))
}

/// Runs a raw Win32 clipboard session under the process-wide lock; `f` receives the open
/// `Clipboard` handle, kept alive for the whole session.
#[cfg(target_os = "windows")]
pub fn clipboard_session<T>(
    f: impl FnOnce(&clipboard_win::Clipboard) -> Result<T, String>,
) -> Result<T, String> {
    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let clip = open_clipboard_with_retry()?;
    f(&clip)
}

// Clipboard bitmap (for the notebook image paste fallback)

/// A bitmap on the system clipboard; `bytes` is the raw DIB (including `BITMAPINFOHEADER`).
/// Deliberately not encoded to PNG here (the backend has no image encoder).
#[derive(Clone, Debug)]
pub struct ClipboardBitmap {
    pub width: u32,
    pub height: u32,
    pub bits_per_pixel: u16,
    pub bytes: Vec<u8>,
}

#[cfg(not(target_os = "windows"))]
pub fn read_bitmap_dib() -> Result<Option<ClipboardBitmap>, String> {
    // Not implemented off Windows: the WebView paste event already carries a `File`.
    Ok(None)
}

// Sequence-number keyed cache (for the has_* availability polls)

/// OS clipboard sequence number; cheap, never opens the clipboard (Windows:
/// GetClipboardSequenceNumber; macOS: NSPasteboard changeCount; Linux: `None`).
pub fn clipboard_seq_num() -> Option<u64> {
    #[cfg(target_os = "windows")]
    {
        Some(u64::from(
            clipboard_win::seq_num().map(|n| n.get()).unwrap_or(0),
        ))
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSPasteboard;
        let pasteboard = NSPasteboard::generalPasteboard();
        Some(pasteboard.changeCount() as u64)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

/// Last clipboard state seen by this process, keyed to the OS sequence number, so
/// `has_timeline_clipboard` can answer without opening the clipboard.
#[derive(Clone, Debug)]
pub struct ClipboardCacheEntry {
    pub seq: u64,
    pub hifi_kind: Option<String>,
    pub hifi_clip_count: u64,
    pub hifi_track_count: u64,
    pub hifi_source_project: Option<String>,
    pub reaper_available: bool,
}

static CLIPBOARD_CACHE: Mutex<Option<ClipboardCacheEntry>> = Mutex::new(None);

pub fn write_clipboard_cache(entry: ClipboardCacheEntry) {
    if let Ok(mut cache) = CLIPBOARD_CACHE.lock() {
        *cache = Some(entry);
    }
}

/// Drop any cached clipboard state (e.g. after an untracked write).
pub fn invalidate_clipboard_cache() {
    if let Ok(mut cache) = CLIPBOARD_CACHE.lock() {
        *cache = None;
    }
}

/// Returns the cached entry if the OS clipboard is unchanged since; else `None`.
pub fn read_clipboard_cache_if_current() -> Option<ClipboardCacheEntry> {
    let seq = clipboard_seq_num()?;
    let cache = CLIPBOARD_CACHE.lock().ok()?;
    let entry = cache.as_ref()?;
    if entry.seq == seq {
        Some(entry.clone())
    } else {
        None
    }
}

/// Whether the REAPERMedia format is on the clipboard right now (refreshes the cache flag).
pub fn has_reaper_format() -> bool {
    #[cfg(target_os = "windows")]
    {
        use clipboard_win::{raw, register_format};
        let format = match register_format(REAPER_MEDIA_FORMAT) {
            Some(format) => format,
            None => return false,
        };
        clipboard_session(|_clip| Ok(raw::is_format_avail(format.get()))).unwrap_or(false)
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSPasteboard;
        use objc2_foundation::NSString;
        let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let pasteboard = NSPasteboard::generalPasteboard();
        let pb_type = NSString::from_str(REAPER_MEDIA_FORMAT);
        pasteboard.dataForType(&pb_type).is_some()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

// Windows

#[cfg(target_os = "windows")]
fn write_contents(
    bytes: &[u8],
    text_summary: &str,
    reaper_bytes: Option<&[u8]>,
) -> Result<(), String> {
    use clipboard_win::{raw, register_format};

    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    // Format registration is cheap and does not require an open clipboard.
    let object_format =
        register_format(OBJECT_FORMAT).ok_or_else(|| "clipboard_format_not_found".to_string())?;
    let reaper_format = reaper_bytes.and_then(|_| register_format(REAPER_MEDIA_FORMAT));

    let mut last_error: Option<String> = None;

    // The whole open, empty, set session is retried as one unit.
    for attempt in 0..WRITE_SESSION_ATTEMPTS {
        let _clipboard = match open_clipboard_with_retry() {
            Ok(clip) => clip,
            Err(error) => {
                last_error = Some(error);
                sleep_backoff(attempt);
                continue;
            }
        };

        if let Err(error) = raw::empty() {
            last_error = Some(format!("clipboard_empty_failed: {}", error));
            drop(_clipboard);
            sleep_backoff(attempt);
            continue;
        }

        if let Err(error) = raw::set_without_clear(object_format.get(), bytes) {
            last_error = Some(format!("clipboard_write_custom_failed: {}", error));
            drop(_clipboard);
            sleep_backoff(attempt);
            continue;
        }

        // REAPERMedia and the text/plain summary are best-effort: the HiFiShifter data is
        // already committed, so an auxiliary failure must not fail the copy.
        if let (Some(format), Some(reaper_bytes)) = (reaper_format.as_ref(), reaper_bytes) {
            if let Err(error) = raw::set_without_clear(format.get(), reaper_bytes) {
                log::error!("[hifishifter] reaper clipboard write failed: {error}");
            }
        }
        if let Err(error) = raw::set_string_with(text_summary, clipboard_win::options::NoClear) {
            log::error!("[hifishifter] clipboard text write failed: {error}");
        }

        return Ok(());
    }

    Err(last_error.unwrap_or_else(|| "clipboard_open_failed".to_string()))
}

#[cfg(target_os = "windows")]
pub fn write_bytes(bytes: &[u8], text_summary: &str) -> Result<(), String> {
    write_contents(bytes, text_summary, None)?;
    invalidate_clipboard_cache();
    Ok(())
}

/// Writes plain text (`CF_UNICODETEXT`) to the system clipboard, replacing the whole logical
/// clipboard. Needs no user gesture, unlike the WebView clipboard API.
#[cfg(target_os = "windows")]
pub fn write_text(text: &str) -> Result<(), String> {
    use clipboard_win::raw;

    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut last_error: Option<String> = None;
    for attempt in 0..WRITE_SESSION_ATTEMPTS {
        let _clipboard = match open_clipboard_with_retry() {
            Ok(clip) => clip,
            Err(error) => {
                last_error = Some(error);
                sleep_backoff(attempt);
                continue;
            }
        };
        // set_string includes EmptyClipboard, which also clears the private object format,
        // so the availability cache must be invalidated after success.
        match raw::set_string(text) {
            Ok(()) => {
                invalidate_clipboard_cache();
                return Ok(());
            }
            Err(error) => {
                last_error = Some(format!("clipboard_write_text_failed: {error}"));
                drop(_clipboard);
                sleep_backoff(attempt);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| "clipboard_open_failed".to_string()))
}

/// Read-only probe with no retry and no process lock: is there HiFiShifter data now.
/// Must not reuse `read_bytes`: the probe would become a source of contention. Any failure
/// returns `None`.
#[cfg(target_os = "windows")]
pub fn peek_bytes() -> Option<Vec<u8>> {
    use clipboard_win::raw;
    if raw::open().is_err() {
        return None;
    }
    let found = (|| {
        if let Some(format) = clipboard_win::register_format(OBJECT_FORMAT) {
            if raw::is_format_avail(format.get()) {
                if let Some(size) = raw::size(format.get()) {
                    // Size is declared by the clipboard owner: over the limit counts as
                    // "format absent" (see MAX_CLIPBOARD_BYTES).
                    if size.get() <= MAX_CLIPBOARD_BYTES {
                        let mut buf = vec![0u8; size.get()];
                        if let Ok(read) = raw::get(format.get(), &mut buf) {
                            buf.truncate(read);
                            if !buf.is_empty() {
                                return Some(buf);
                            }
                        }
                    } else {
                        log::warn!(
                            "[clipboard] ignoring a {}-byte object format blob (limit {})",
                            size.get(),
                            MAX_CLIPBOARD_BYTES
                        );
                    }
                }
            }
        }
        // Legacy writers only used the text envelope. CF_UNICODETEXT is predefined (id 13).
        const CF_UNICODETEXT: u32 = 13;
        if raw::is_format_avail(CF_UNICODETEXT) {
            if let Some(size) = raw::size(CF_UNICODETEXT) {
                if size.get() <= MAX_CLIPBOARD_BYTES {
                    let mut buf = vec![0u8; size.get()];
                    if let Ok(read) = raw::get(CF_UNICODETEXT, &mut buf) {
                        buf.truncate(read);
                        // UTF-16LE, NUL terminator stripped.
                        let units: Vec<u16> = buf
                            .chunks_exact(2)
                            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                            .take_while(|unit| *unit != 0)
                            .collect();
                        let text = String::from_utf16_lossy(&units);
                        return decode_text_envelope(text.trim());
                    }
                } else {
                    log::warn!(
                        "[clipboard] ignoring a {}-byte CF_UNICODETEXT blob (limit {})",
                        size.get(),
                        MAX_CLIPBOARD_BYTES
                    );
                }
            }
        }
        None
    })();
    let _ = raw::close();
    found
}

/// Off Windows there is no exclusive-open contention, so a plain read suffices.
#[cfg(not(target_os = "windows"))]
pub fn peek_bytes() -> Option<Vec<u8>> {
    read_bytes().ok().flatten()
}

#[cfg(target_os = "windows")]
pub fn write_bytes_with_reaper(
    bytes: &[u8],
    text_summary: &str,
    reaper_bytes: Option<&[u8]>,
) -> Result<(), String> {
    write_contents(bytes, text_summary, reaper_bytes)?;
    invalidate_clipboard_cache();
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn read_bytes() -> Result<Option<Vec<u8>>, String> {
    use clipboard_win::{raw, register_format};

    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _clipboard = open_clipboard_with_retry()?;

    if let Some(format) = register_format(OBJECT_FORMAT) {
        if raw::is_format_avail(format.get()) {
            let size = raw::size(format.get()).ok_or_else(|| "clipboard_empty".to_string())?;
            // Over the limit counts as "format absent" (falls to the text envelope path);
            // see MAX_CLIPBOARD_BYTES.
            if size.get() > MAX_CLIPBOARD_BYTES {
                log::warn!(
                    "[clipboard] ignoring a {}-byte object format blob (limit {})",
                    size.get(),
                    MAX_CLIPBOARD_BYTES
                );
            } else {
                let mut buf = vec![0u8; size.get()];
                let bytes_read = raw::get(format.get(), &mut buf)
                    .map_err(|e| format!("clipboard_read_failed: {}", e))?;
                buf.truncate(bytes_read);
                if !buf.is_empty() {
                    return Ok(Some(buf));
                }
            }
        }
    }

    use clipboard_win::Getter;
    let mut text = String::new();
    match clipboard_win::formats::Unicode.read_clipboard(&mut text) {
        Ok(_) => Ok(decode_text_envelope(text.trim())),
        Err(_) => Ok(None),
    }
}

/// Per-format read cap in bytes (256 MiB). The size comes from the clipboard owner, so check
/// it before allocating; over the limit counts as "format absent" (a 4 GiB block would abort
/// the host).
#[cfg(target_os = "windows")]
pub(crate) const MAX_CLIPBOARD_BYTES: usize = 256 * 1024 * 1024;

/// Reads the clipboard bitmap (Windows `CF_DIB`) as a raw DIB, not a displayable image file.
/// Screenshot tools only put a bitmap on the clipboard, so this process must read it.
#[cfg(target_os = "windows")]
pub fn read_bitmap_dib() -> Result<Option<ClipboardBitmap>, String> {
    use clipboard_win::raw;

    // `CF_DIB` is predefined (id 8).
    const CF_DIB: u32 = 8;

    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _clipboard = open_clipboard_with_retry()?;

    if !raw::is_format_avail(CF_DIB) {
        return Ok(None);
    }
    let size = raw::size(CF_DIB).ok_or_else(|| "clipboard_empty".to_string())?;
    if size.get() > MAX_CLIPBOARD_BYTES {
        log::warn!(
            "[clipboard] refusing a {}-byte CF_DIB (limit {})",
            size.get(),
            MAX_CLIPBOARD_BYTES
        );
        return Ok(None);
    }
    let mut buf = vec![0u8; size.get()];
    let bytes_read =
        raw::get(CF_DIB, &mut buf).map_err(|e| format!("clipboard_bitmap_read_failed: {}", e))?;
    buf.truncate(bytes_read);

    // BITMAPINFOHEADER is at least 40 bytes; shorter means not a bitmap.
    if buf.len() < 40 {
        return Ok(None);
    }
    let width = i32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let height = i32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let bits_per_pixel = u16::from_le_bytes([buf[14], buf[15]]);

    Ok(Some(ClipboardBitmap {
        // Negative height means a top-down bitmap; take absolute values to be tolerant.
        width: width.unsigned_abs(),
        height: height.unsigned_abs(),
        bits_per_pixel,
        bytes: buf,
    }))
}

// macOS

#[cfg(target_os = "macos")]
fn write_contents(
    bytes: &[u8],
    text_summary: &str,
    reaper_bytes: Option<&[u8]>,
) -> Result<(), String> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::{NSData, NSString};

    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let pasteboard = NSPasteboard::generalPasteboard();
    let _ = pasteboard.clearContents();

    let text_ns = NSString::from_str(text_summary);
    let text_type = NSString::from_str("public.utf8-plain-text");
    if !pasteboard.setString_forType(&text_ns, &text_type) {
        return Err("clipboard_write_text_failed".to_string());
    }

    let data = NSData::with_bytes(bytes);
    let format_ns = NSString::from_str(OBJECT_FORMAT);
    let _ = pasteboard.setData_forType(Some(&data), &format_ns);

    // REAPERMedia is best-effort on macOS as well.
    if let Some(reaper_bytes) = reaper_bytes {
        let reaper_data = NSData::with_bytes(reaper_bytes);
        let reaper_format_ns = NSString::from_str(REAPER_MEDIA_FORMAT);
        if !pasteboard.setData_forType(Some(&reaper_data), &reaper_format_ns) {
            log::error!("[hifishifter] reaper clipboard write failed");
        }
    }

    Ok(())
}

#[cfg(target_os = "macos")]
pub fn write_bytes(bytes: &[u8], text_summary: &str) -> Result<(), String> {
    write_contents(bytes, text_summary, None)?;
    invalidate_clipboard_cache();
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn write_text(text: &str) -> Result<(), String> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let pasteboard = NSPasteboard::generalPasteboard();
    let _ = pasteboard.clearContents();
    let text_ns = NSString::from_str(text);
    let text_type = NSString::from_str("public.utf8-plain-text");
    if !pasteboard.setString_forType(&text_ns, &text_type) {
        return Err("clipboard_write_text_failed".to_string());
    }
    invalidate_clipboard_cache();
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn write_bytes_with_reaper(
    bytes: &[u8],
    text_summary: &str,
    reaper_bytes: Option<&[u8]>,
) -> Result<(), String> {
    write_contents(bytes, text_summary, reaper_bytes)?;
    invalidate_clipboard_cache();
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn read_bytes() -> Result<Option<Vec<u8>>, String> {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;

    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let pasteboard = NSPasteboard::generalPasteboard();

    let format_ns = NSString::from_str(OBJECT_FORMAT);
    if let Some(data) = pasteboard.dataForType(&format_ns) {
        let bytes = data.to_vec();
        if !bytes.is_empty() {
            return Ok(Some(bytes));
        }
    }

    let text_type = NSString::from_str("public.utf8-plain-text");
    if let Some(text) = pasteboard.stringForType(&text_type) {
        return Ok(decode_text_envelope(text.to_string().trim()));
    }
    Ok(None)
}

// Linux

// Wayland/X11 detection uses `linux_clipboard::is_wayland_session` everywhere.
#[cfg(target_os = "linux")]
pub fn write_bytes(bytes: &[u8], text_summary: &str) -> Result<(), String> {
    let formats: Vec<(&str, &[u8])> = vec![
        (OBJECT_FORMAT, bytes),
        ("UTF8_STRING", text_summary.as_bytes()),
        ("text/plain", text_summary.as_bytes()),
    ];
    let result = crate::linux_clipboard::write_multi(&formats);
    if result.is_ok() {
        invalidate_clipboard_cache();
    }
    result
}

/// Linux: same ownership session as `write_bytes`, publishing only plain-text targets
/// (Wayland gets a single target because duplicate MIME sources fail `copy_multi`).
#[cfg(target_os = "linux")]
pub fn write_text(text: &str) -> Result<(), String> {
    let formats: Vec<(&str, &[u8])> = if crate::linux_clipboard::is_wayland_session() {
        vec![("text/plain", text.as_bytes())]
    } else {
        vec![
            ("UTF8_STRING", text.as_bytes()),
            ("text/plain", text.as_bytes()),
        ]
    };
    let result = crate::linux_clipboard::write_multi(&formats);
    if result.is_ok() {
        invalidate_clipboard_cache();
    }
    result
}

/// Linux co-writes REAPERMedia (SWELL MIME name and legacy short target) in the same
/// ownership session.
#[cfg(target_os = "linux")]
pub fn write_bytes_with_reaper(
    bytes: &[u8],
    text_summary: &str,
    reaper_bytes: Option<&[u8]>,
) -> Result<(), String> {
    let mut formats: Vec<(&str, &[u8])> = vec![(OBJECT_FORMAT, bytes)];
    if let Some(reaper_bytes) = reaper_bytes {
        formats.push((
            crate::linux_clipboard::REAPER_MEDIA_LINUX_FORMAT,
            reaper_bytes,
        ));
        formats.push((
            crate::linux_clipboard::REAPER_MEDIA_LEGACY_FORMAT,
            reaper_bytes,
        ));
    }
    formats.push(("UTF8_STRING", text_summary.as_bytes()));
    formats.push(("text/plain", text_summary.as_bytes()));
    let result = crate::linux_clipboard::write_multi(&formats);
    if result.is_ok() {
        invalidate_clipboard_cache();
    }
    result
}

#[cfg(target_os = "linux")]
pub fn read_bytes() -> Result<Option<Vec<u8>>, String> {
    use std::process::Command;

    let _guard = CLIPBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let is_wayland = crate::linux_clipboard::is_wayland_session();

    let custom = if is_wayland {
        Command::new("wl-paste")
            .args(["--type", OBJECT_FORMAT])
            .output()
    } else {
        Command::new("xclip")
            .args(["-selection", "clipboard", "-target", OBJECT_FORMAT, "-o"])
            .output()
    };

    if let Ok(output) = custom {
        if output.status.success() && !output.stdout.is_empty() {
            return Ok(Some(output.stdout));
        }
    }

    let text = if is_wayland {
        Command::new("wl-paste").args(["--no-newline"]).output()
    } else {
        Command::new("xclip")
            .args(["-selection", "clipboard", "-o"])
            .output()
    };

    match text {
        Ok(output) if output.status.success() => Ok(decode_text_envelope(
            String::from_utf8_lossy(&output.stdout).trim(),
        )),
        _ => Ok(None),
    }
}

// Unsupported platform

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn write_bytes(_bytes: &[u8], _text_summary: &str) -> Result<(), String> {
    Err("clipboard_unsupported_platform".to_string())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn write_text(_text: &str) -> Result<(), String> {
    Err("clipboard_unsupported_platform".to_string())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn write_bytes_with_reaper(
    _bytes: &[u8],
    _text_summary: &str,
    _reaper_bytes: Option<&[u8]>,
) -> Result<(), String> {
    Err("clipboard_unsupported_platform".to_string())
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub fn read_bytes() -> Result<Option<Vec<u8>>, String> {
    Err("clipboard_unsupported_platform".to_string())
}

#[cfg(test)]
mod text_validation_tests {
    use super::*;

    #[test]
    fn an_empty_payload_is_rejected_before_touching_the_clipboard() {
        assert_eq!(validate_clipboard_text(""), Err("empty clipboard text"));
    }

    #[test]
    fn the_size_cap_is_shared_by_both_hosts() {
        let too_large = "x".repeat(MAX_CLIPBOARD_TEXT_BYTES + 1);
        assert_eq!(
            validate_clipboard_text(&too_large),
            Err("clipboard text too large")
        );
        assert!(validate_clipboard_text("HiFiShifter 0.2.0\ncommit: abc").is_ok());
    }
}
