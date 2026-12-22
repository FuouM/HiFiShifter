//! System clipboard commands: plain-text write plus HiFiShifter private object format.
//!
//! Design notes: docs/backend/src-tauri/commands/clipboard.md

use serde_json::{json, Value};

use super::common;

/// Plain-text clipboard write, shared by "copy path" / "copy link".
#[tauri::command(rename_all = "camelCase")]
pub fn write_clipboard_text(text: String) -> Value {
    common::guard_command(
        "write_clipboard_text",
        json!({ "ok": false, "error": "panic in command: write_clipboard_text" }),
        || {
            if let Err(reason) =
                hifishifter_clipboard::system_clipboard::validate_clipboard_text(&text)
            {
                return json!({ "ok": false, "error": reason });
            }
            match hifishifter_clipboard::system_clipboard::write_text(&text) {
                Ok(()) => json!({ "ok": true }),
                Err(error) => json!({ "ok": false, "error": error }),
            }
        },
    )
}

#[tauri::command(rename_all = "camelCase")]
pub fn write_system_clipboard_object(payload: String, text_summary: Option<String>) -> Value {
    common::guard_command(
        "write_system_clipboard_object",
        json!({ "ok": false, "error": "panic in command: write_system_clipboard_object" }),
        || {
            let summary = text_summary
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "HiFiShifter data copied. Paste in HiFiShifter.".to_string());
            // Single-clipboard rule: this write replaces the whole logical clipboard
            // (the timeline clip payload goes with `empty()`); last copy wins.
            match hifishifter_clipboard::system_clipboard::write_bytes(payload.as_bytes(), &summary)
            {
                Ok(()) => {
                    // Record the cache (fast path for clipboard_kind probing and availability
                    // polling): the param-line payload holds the slot, so timeline
                    // availability is unavailable (counts 0).
                    if let Some(seq) = hifishifter_clipboard::system_clipboard::clipboard_seq_num()
                    {
                        hifishifter_clipboard::system_clipboard::write_clipboard_cache(
                            hifishifter_clipboard::system_clipboard::ClipboardCacheEntry {
                                seq,
                                hifi_kind: Some("param".to_string()),
                                hifi_clip_count: 0,
                                hifi_track_count: 0,
                                hifi_source_project: None,
                                // `empty()` in write_contents cleared REAPERMedia.
                                reaper_available: false,
                            },
                        );
                    }
                    json!({ "ok": true })
                }
                Err(error) => json!({ "ok": false, "error": error }),
            }
        },
    )
}

#[tauri::command(rename_all = "camelCase")]
pub fn read_system_clipboard_object() -> Value {
    common::guard_command(
        "read_system_clipboard_object",
        json!({ "ok": false, "error": "panic in command: read_system_clipboard_object" }),
        || match hifishifter_clipboard::system_clipboard::read_bytes() {
            Ok(Some(bytes)) => match String::from_utf8(bytes) {
                Ok(text) => json!({ "ok": true, "available": true, "payload": text }),
                // A binary payload (e.g. timeline MessagePack) means "no param-line data"
                // for this reader; the frontend falls back to its internal clipboard.
                Err(_) => json!({ "ok": true, "available": false }),
            },
            Ok(None) => json!({ "ok": true, "available": false }),
            Err(error) => json!({ "ok": false, "error": error }),
        },
    )
}
