//! The type-filter vocabulary of the save-as / open dialogs: the single definition in the repo.
//!
//! Design notes: docs/backend/hifishifter-kernel/file_types.md

use std::sync::LazyLock;

/// Type filter one dialog should carry. String/Vec rather than `&'static str` because the
/// attachment save-as extension comes from the asset itself (a file the user pasted into the
/// notebook), which does not exist at compile time while the fixed kinds must be statically
/// available; one type for both lets call sites face a single shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileType {
    /// Human-readable type name for the dropdown.
    name: String,
    /// Dot-free lowercase extensions; the first is the default extension.
    extensions: Vec<String>,
}

impl FileType {
    /// Builds and **normalizes**: strips the leading dot, lowercases, drops empty items,
    /// deduplicates by first occurrence. Normalizing in construction because the extension
    /// appears in three places (COM pattern string, GTK pattern, macOS allowedFileTypes); an
    /// "MID" or ".mid" in any of them silently disables the filter, differently per platform, so
    /// the built value should have just one form instead of three defenses.
    pub fn new<I, S>(name: impl Into<String>, extensions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut normalized: Vec<String> = Vec::new();
        for extension in extensions {
            let extension = extension.into();
            let extension = extension
                .trim()
                .trim_start_matches('.')
                .to_ascii_lowercase();
            if extension.is_empty() || normalized.contains(&extension) {
                continue;
            }
            normalized.push(extension);
        }
        Self {
            name: name.into(),
            extensions: normalized,
        }
    }

    /// Builds from the **asset's own extension** (attachment save-as). The name derives from the
    /// extension ("PNG File") instead of a fixed "file": "PNG File" in the dropdown is the one
    /// phrase the user can judge.
    pub fn asset(extension: &str) -> Self {
        let normalized = extension
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        let name = if normalized.is_empty() {
            "File".to_string()
        } else {
            format!("{} File", normalized.to_ascii_uppercase())
        };
        Self::new(name, [normalized])
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// All extensions (dot-free, lowercase; the first is the default extension).
    pub fn extensions(&self) -> &[String] {
        &self.extensions
    }

    /// rfd add_filter wants &[&str].
    pub fn extension_refs(&self) -> Vec<&str> {
        self.extensions.iter().map(String::as_str).collect()
    }

    /// Default extension (no dot). Returns an empty string for an empty table; call sites skip
    /// SetDefaultExtension on that.
    pub fn default_extension(&self) -> &str {
        self.extensions.first().map(String::as_str).unwrap_or("")
    }

    /// COM's COMDLG_FILTERSPEC wants **one** pattern string: `*.mid;*.midi`.
    pub fn com_pattern(&self) -> String {
        self.extensions
            .iter()
            .map(|extension| format!("*.{extension}"))
            .collect::<Vec<_>>()
            .join(";")
    }

    /// GTK's FileFilter takes one pattern per entry (add_pattern accepts a single pattern).
    pub fn patterns(&self) -> Vec<String> {
        self.extensions
            .iter()
            .map(|extension| format!("*.{extension}"))
            .collect()
    }

    /// Whether this filter can really express anything (at least one extension, and a name).
    /// Giving the system an empty filter makes most platforms silently degrade to "all files",
    /// the symptom being fixed; better for call sites to check explicitly than degrade silently.
    pub fn is_usable(&self) -> bool {
        !self.extensions.is_empty() && !self.name.trim().is_empty()
    }
}

pub static DIAGNOSTICS_ZIP: LazyLock<FileType> =
    LazyLock::new(|| FileType::new("Diagnostics Archive", ["zip"]));

/// MIDI file (import / export). Two extensions because the app always accepted mid + midi while
/// the plugin accepted only mid: one dialog behaved differently, and a .midi file named by app
/// habit could not be selected in the plugin.
pub static MIDI: LazyLock<FileType> = LazyLock::new(|| FileType::new("MIDI File", ["mid", "midi"]));

/// Pure data export (layout / theme / vibrato presets).
pub static HIFISHIFTER_JSON: LazyLock<FileType> =
    LazyLock::new(|| FileType::new("HiFiShifter Data", ["json"]));

pub static NOTEBOOK_MARKDOWN: LazyLock<FileType> =
    LazyLock::new(|| FileType::new("Markdown Document", ["md"]));

pub static NOTEBOOK_HTML: LazyLock<FileType> =
    LazyLock::new(|| FileType::new("HTML Document", ["html"]));

/// Type table of notebook body export: one entry by the user's chosen format. It goes by
/// extension rather than a format enum because the frontend sends only the extension; an enum
/// mapping would turn "frontend added a format, backend did not follow" into a silent empty
/// filter, while by extension it at least degrades to a readable name like "X File".
pub fn notebook_document(extension: &str) -> FileType {
    let normalized = extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    match normalized.as_str() {
        "md" => NOTEBOOK_MARKDOWN.clone(),
        "html" => NOTEBOOK_HTML.clone(),
        _ => FileType::asset(&normalized),
    }
}

/// The standalone app's project file (save as / open).
pub static HIFISHIFTER_PROJECT: LazyLock<FileType> =
    LazyLock::new(|| FileType::new("HiFiShifter Project", ["hshp", "hsp"]));

pub static HIFISHIFTER_PROJECT_BACKUP: LazyLock<FileType> =
    LazyLock::new(|| FileType::new("HiFiShifter Backup Project", ["hshp-bak", "hsp-bak"]));

/// Pure JSON project (legacy format / compatibility import).
pub static JSON_PROJECT: LazyLock<FileType> =
    LazyLock::new(|| FileType::new("JSON Project", ["json"]));

pub static REAPER_PROJECT: LazyLock<FileType> =
    LazyLock::new(|| FileType::new("Reaper Project", ["rpp"]));

pub static REAPER_PROJECT_BACKUP: LazyLock<FileType> =
    LazyLock::new(|| FileType::new("Reaper Backup Project", ["rpp-bak"]));

pub static VOCALSHIFTER_PROJECT: LazyLock<FileType> =
    LazyLock::new(|| FileType::new("VocalShifter Project", ["vshp", "vsp"]));

pub static WAV_AUDIO: LazyLock<FileType> = LazyLock::new(|| FileType::new("WAV", ["wav"]));

#[cfg(test)]
mod tests {
    use super::*;

    /// Every table entry must be self-consistent: non-empty name, dot-free lowercase extensions,
    /// no duplicates. The table is the single input of all four platforms; a badly written entry
    /// shows up as an empty dropdown on Windows, "type mismatch" on macOS and unselectable files on
    /// Linux, symptoms far from "one extra dot in an extension".
    #[test]
    fn every_vocabulary_entry_is_self_consistent() {
        let table: [(&str, &LazyLock<FileType>); 10] = [
            ("DIAGNOSTICS_ZIP", &DIAGNOSTICS_ZIP),
            ("MIDI", &MIDI),
            ("HIFISHIFTER_JSON", &HIFISHIFTER_JSON),
            ("NOTEBOOK_MARKDOWN", &NOTEBOOK_MARKDOWN),
            ("NOTEBOOK_HTML", &NOTEBOOK_HTML),
            ("HIFISHIFTER_PROJECT", &HIFISHIFTER_PROJECT),
            ("HIFISHIFTER_PROJECT_BACKUP", &HIFISHIFTER_PROJECT_BACKUP),
            ("JSON_PROJECT", &JSON_PROJECT),
            ("REAPER_PROJECT", &REAPER_PROJECT),
            ("VOCALSHIFTER_PROJECT", &VOCALSHIFTER_PROJECT),
        ];
        for (label, file_type) in table {
            assert!(file_type.is_usable(), "{label} 没有可用的过滤器");
            assert!(!file_type.name().trim().is_empty(), "{label} 缺类型名");
            let mut seen = std::collections::BTreeSet::new();
            for extension in file_type.extensions() {
                assert!(!extension.is_empty(), "{label} 有空扩展名");
                assert!(
                    !extension.starts_with('.'),
                    "{label} 的扩展名带点：{extension}"
                );
                assert_eq!(
                    extension.to_ascii_lowercase(),
                    *extension,
                    "{label} 的扩展名不是小写：{extension}"
                );
                assert!(
                    seen.insert(extension.clone()),
                    "{label} 扩展名重复：{extension}"
                );
            }
            assert_eq!(
                file_type.default_extension(),
                file_type.extensions()[0],
                "{label} 的默认扩展名必须是第一条"
            );
        }
    }

    /// Construction normalizes: leading dots, case, empty items and duplicates must all be
    /// absorbed.
    #[test]
    fn construction_normalizes_extensions() {
        let file_type = FileType::new("Thing", [".MID", "midi", " ", ".mid"]);
        assert_eq!(file_type.extensions(), ["mid", "midi"]);
        assert_eq!(file_type.name(), "Thing");
    }

    /// COM's pattern is one semicolon string and GTK's patterns are independent strings; both
    /// must come from the same source.
    #[test]
    fn the_two_pattern_shapes_agree_with_the_extension_list() {
        assert_eq!(MIDI.com_pattern(), "*.mid;*.midi");
        assert_eq!(MIDI.patterns(), ["*.mid", "*.midi"]);
        assert_eq!(MIDI.extension_refs(), ["mid", "midi"]);
        assert_eq!(MIDI.default_extension(), "mid");
    }

    /// Attachment save-as builds from the asset extension; the name must be readable.
    #[test]
    fn asset_filters_derive_a_readable_name() {
        let file_type = FileType::asset(".PNG");
        assert_eq!(file_type.name(), "PNG File");
        assert_eq!(file_type.extensions(), ["png"]);
    }

    /// Each notebook format has its own type name; an unknown extension degrades to the asset
    /// name rather than an empty filter.
    #[test]
    fn notebook_documents_map_by_extension() {
        assert_eq!(notebook_document("md").name(), "Markdown Document");
        assert_eq!(notebook_document(".HTML").name(), "HTML Document");
        let fallback = notebook_document("rtf");
        assert_eq!(fallback.name(), "RTF File");
        assert!(fallback.is_usable());
    }
}
