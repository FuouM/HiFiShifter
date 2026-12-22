//! Extension to MIME type mapping (SAF `EXTRA_MIME_TYPES` accepts only MIME types).
//!
//! Design notes: docs/backend/src-tauri/platform/mime.md

/// One extension to a MIME type; `None` when unknown. The table is wide on purpose: it
/// decides what the system picker shows.
pub fn for_extension(extension: &str) -> Option<&'static str> {
    let extension = extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    Some(match extension.as_str() {
        // ── audio ───────────────────────────────────────────────────────────
        "wav" => "audio/x-wav",
        "flac" => "audio/flac",
        "mp3" | "mp2" | "mpa" => "audio/mpeg",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "aac" | "m4a" => "audio/mp4",
        "aif" | "aiff" => "audio/aiff",
        "wma" => "audio/x-ms-wma",
        "ac3" | "eac3" => "audio/ac3",
        "ape" => "audio/x-ape",
        "wv" => "audio/x-wavpack",
        "dts" => "audio/vnd.dts",
        "amr" => "audio/3gpp",
        "mid" | "midi" => "audio/midi",
        // ── video ───────────────────────────────────────────────────────────
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "flv" => "video/x-flv",
        "wmv" => "video/x-ms-wmv",
        "ts" | "mts" | "m2ts" => "video/mp2t",
        "vob" | "mpg" | "mpeg" => "video/mpeg",
        "3gp" | "3g2" => "video/3gpp",
        "ogv" => "video/ogg",
        "rm" | "rmvb" => "application/vnd.rn-realmedia",
        // ── images (notebook illustrations / covers) ─────────────────────────
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        // ── documents / projects / text ──────────────────────────────────────
        "zip" => "application/zip",
        "json" => "application/json",
        "md" => "text/markdown",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "hshp" => "application/octet-stream",
        _ => return None,
    })
}

/// A set of extensions to a deduplicated MIME list for `EXTRA_MIME_TYPES`. One unknown
/// extension returns an empty list (no filtering), so no file gets hidden.
pub fn for_extensions(extensions: &[String]) -> Vec<String> {
    let mut mime_types: Vec<String> = Vec::new();
    for extension in extensions {
        match for_extension(extension) {
            Some(mime_type) => {
                if !mime_types.iter().any(|existing| existing == mime_type) {
                    mime_types.push(mime_type.to_string());
                }
            }
            None => return Vec::new(),
        }
    }
    mime_types
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_the_media_extensions_the_dialog_offers() {
        assert_eq!(for_extension("WAV"), Some("audio/x-wav"));
        assert_eq!(for_extension(".flac"), Some("audio/flac"));
        assert_eq!(for_extension("mp4"), Some("video/mp4"));
        assert_eq!(for_extension("exe"), None);
    }

    #[test]
    fn deduplicates_and_keeps_order() {
        let types = for_extensions(&["wav".into(), "aif".into(), "mp3".into()]);
        assert_eq!(types, vec!["audio/x-wav", "audio/aiff", "audio/mpeg"]);
    }

    #[test]
    fn an_unknown_extension_disables_filtering_entirely() {
        // Assert empty: showing all files beats hiding the user's files.
        let types = for_extensions(&["wav".into(), "exe".into()]);
        assert!(types.is_empty());
    }
}
