//! Plugin format + host name to log file name (pure functions, fully unit-testable).
//!
//! Design notes: docs/backend/hifishifter-plugin-core/plugin_log_name.md

/// Maximum length of one stem, in characters.
const MAX_SLUG_CHARS: usize = 40;

/// Placeholder stem when unknown (or unregistered).
const UNKNOWN: &str = "unknown";

/// Windows device names: `CON.log` and the like are still devices to the system.
const RESERVED_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// External text to a file name stem; `None` when unusable. Public so shells can validate
/// the tag they register.
pub fn host_slug(name: &str) -> Option<String> {
    let mut slug = String::with_capacity(name.len().min(MAX_SLUG_CHARS));
    let mut last_was_separator = false;
    for character in name.chars() {
        if slug.chars().count() >= MAX_SLUG_CHARS {
            break;
        }
        let mapped = if character.is_ascii_alphanumeric() {
            character.to_ascii_lowercase()
        } else if character == '.' || character == '_' || character == '-' {
            character
        } else {
            '-'
        };
        // Collapse consecutive separators: "A  B" must not become a--b.
        if mapped == '-' || mapped == '.' || mapped == '_' {
            if last_was_separator {
                continue;
            }
            last_was_separator = true;
        } else {
            last_was_separator = false;
        }
        slug.push(mapped);
    }
    let trimmed = slug.trim_matches(|c| c == '-' || c == '.' || c == '_');
    if trimmed.is_empty() {
        return None;
    }
    if RESERVED_NAMES.contains(&trimmed) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Safe stem: falls back to unknown; an empty or illegal string never reaches a file name.
fn safe_slug(value: Option<&str>) -> String {
    value
        .and_then(host_slug)
        .unwrap_or_else(|| UNKNOWN.to_string())
}

/// Final log file name: `plugin-<format>-<host>.log`. A missing part degrades to unknown
/// without changing the shape.
pub fn log_file_name(format: Option<&str>, host: Option<&str>) -> String {
    format!("plugin-{}-{}.log", safe_slug(format), safe_slug(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Naming contract: format before host, both present, fixed extension.
    #[test]
    fn the_name_carries_both_the_format_and_the_host() {
        assert_eq!(
            log_file_name(Some("vst3"), Some("REAPER")),
            "plugin-vst3-reaper.log"
        );
        assert_eq!(
            log_file_name(Some("clap"), Some("REAPER")),
            "plugin-clap-reaper.log"
        );
        assert_eq!(
            log_file_name(Some("clap"), Some("Cubase 15")),
            "plugin-clap-cubase-15.log"
        );
        // A future format needs no change here: it is just another stem.
        assert_eq!(
            log_file_name(Some("au"), Some("Logic Pro")),
            "plugin-au-logic-pro.log"
        );
    }

    /// Two formats in one host must land in different files.
    #[test]
    fn formats_never_share_a_log_file() {
        assert_ne!(
            log_file_name(Some("vst3"), Some("REAPER")),
            log_file_name(Some("clap"), Some("REAPER"))
        );
    }

    /// A missing format or host becomes unknown; the shape is unchanged.
    #[test]
    fn missing_dimensions_fall_back_to_unknown_without_changing_the_shape() {
        assert_eq!(
            log_file_name(None, Some("REAPER")),
            "plugin-unknown-reaper.log"
        );
        assert_eq!(log_file_name(Some("clap"), None), "plugin-clap-unknown.log");
        assert_eq!(log_file_name(None, None), "plugin-unknown-unknown.log");
    }

    /// Path separators must never reach the file name (both format and host pass this gate).
    #[test]
    fn path_separators_are_folded_away() {
        for value in ["../../etc/passwd", "..\\windows\\system32"] {
            let name = log_file_name(Some(value), Some(value));
            assert!(!name.contains('/'), "{name}");
            assert!(!name.contains('\\'), "{name}");
            assert!(!name.contains(".."), "{name}");
            assert!(name.starts_with("plugin-"), "{name}");
            assert!(name.ends_with(".log"), "{name}");
        }
    }

    #[test]
    fn windows_device_names_fall_back_to_unknown() {
        for name in ["CON", "nul", "COM1", "lpt9"] {
            assert_eq!(host_slug(name), None, "{name}");
            assert!(
                log_file_name(Some(name), Some(name)).contains("unknown"),
                "{name}"
            );
        }
    }

    #[test]
    fn empty_or_punctuation_only_names_fall_back_to_unknown() {
        assert_eq!(host_slug(""), None);
        assert_eq!(host_slug("   "), None);
        assert_eq!(host_slug("///"), None);
    }

    #[test]
    fn overlong_names_are_cut_without_splitting_characters() {
        let long = "a".repeat(200);
        assert_eq!(host_slug(&long), Some("a".repeat(MAX_SLUG_CHARS)));
    }

    /// Case variants of one host must share one file.
    #[test]
    fn case_variants_share_one_file() {
        assert_eq!(
            log_file_name(Some("CLAP"), Some("Reaper")),
            log_file_name(Some("clap"), Some("REAPER"))
        );
    }
}
