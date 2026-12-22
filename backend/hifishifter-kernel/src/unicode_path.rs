//! Unicode normalization of project / archive file names.
//!
//! macOS APFS/HFS+ often hands file names as NFD, Windows extractors write NFC: identical to the
//! eye, different code points, so `Path::exists()` fails. All relative paths written into
//! projects/archives and compared on open must go through here.
//!
//! Scope: string normalization and variant checks of known paths only; no read_dir, no recursion,
//! no index. Missing files are left to the manual "recapture missing media" fallback.

use unicode_normalization::UnicodeNormalization;

/// Canonical form for display / persistence: NFC.
pub fn normalize_text_nfc(value: &str) -> String {
    value.nfc().collect()
}

/// Form compatible with actual macOS file names: NFD.
pub fn normalize_text_nfd(value: &str) -> String {
    value.nfd().collect()
}

/// Relative path: unified `/` separators + per-segment NFC.
pub fn normalize_relative_path(value: &str) -> String {
    value
        .replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .map(normalize_text_nfc)
        .collect::<Vec<_>>()
        .join("/")
}

/// Relative path: unified `/` separators + per-segment NFD.
pub fn normalize_relative_path_nfd(value: &str) -> String {
    value
        .replace('\\', "/")
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .map(normalize_text_nfd)
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfc_and_nfd_are_equivalent_for_dakuten() {
        assert_eq!(normalize_text_nfc("ド"), "ド");
        assert_eq!(normalize_text_nfd("ド"), "ド");
    }

    #[test]
    fn relative_paths_normalize_separators_and_segments() {
        assert_eq!(normalize_relative_path("A\\ド.wav"), "A/ド.wav");
        assert_eq!(normalize_relative_path_nfd("A/ド.wav"), "A/ド.wav");
    }
}
