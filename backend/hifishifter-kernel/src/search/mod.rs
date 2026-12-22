//! Search: CJK transliteration + tiered matching.
//!
//! Design notes: docs/backend/hifishifter-kernel/search/mod.md

pub mod matcher;
pub mod translit;

// Only items consumed outside the module are re-exported; the rest (score constants etc.) go
// through `matcher::`.
pub use matcher::{match_translit, MatchInfo, MatchOptions, Query, SearchMode, SCORE_LITERAL};
pub use translit::{translit, Translit, TranslitOptions};

pub const DEFAULT_MAX_RESULTS: usize = 500;
/// Upper bound of the result cap (guards against a memory-exhausting frontend value).
pub const MAX_MAX_RESULTS: usize = 5000;

/// Search command parameters, all optional (defaults: smart matching, all transliterations, 500).
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchOptions {
    pub mode: Option<SearchMode>,
    pub heteronym: Option<bool>,
    pub japanese_long_vowel: Option<bool>,
    pub korean_choseong: Option<bool>,
    pub max_results: Option<usize>,
    /// Whether directories are also results (default no); per query, not a persisted setting.
    pub include_dirs: Option<bool>,
    /// Whether dot-prefixed hidden items are included (default no).
    pub include_hidden: Option<bool>,
}

/// Separate cap for directory results (they do not take `max_results` slots).
pub const MAX_DIR_RESULTS: usize = 50;

impl SearchOptions {
    pub fn match_options(&self) -> MatchOptions {
        let default = MatchOptions::default();
        MatchOptions {
            mode: self.mode.unwrap_or(default.mode),
            translit: TranslitOptions {
                heteronym: self.heteronym.unwrap_or(default.translit.heteronym),
                japanese_long_vowel: self
                    .japanese_long_vowel
                    .unwrap_or(default.translit.japanese_long_vowel),
                korean_choseong: self
                    .korean_choseong
                    .unwrap_or(default.translit.korean_choseong),
            },
        }
    }

    pub fn max_results(&self) -> usize {
        self.max_results
            .unwrap_or(DEFAULT_MAX_RESULTS)
            .clamp(1, MAX_MAX_RESULTS)
    }

    pub fn include_dirs(&self) -> bool {
        self.include_dirs.unwrap_or(false)
    }

    pub fn include_hidden(&self) -> bool {
        self.include_hidden.unwrap_or(false)
    }
}

/// Return item of the `transliterate` command (all forms the frontend needs for its index).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslitResult {
    pub latin: String,
    pub compact: String,
    pub initials: String,
    pub variants: Vec<String>,
}

impl From<Translit> for TranslitResult {
    fn from(value: Translit) -> Self {
        Self {
            latin: value.latin,
            compact: value.compact,
            initials: value.initials,
            variants: value.variants,
        }
    }
}

/// Batch transliteration for the frontend index (avoids hundreds of IPC round trips).
pub fn transliterate_batch(texts: &[String], options: &SearchOptions) -> Vec<TranslitResult> {
    let opts = options.match_options().translit;
    texts
        .iter()
        .map(|text| TranslitResult::from(translit(text, &opts)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_default_to_smart_and_all_translit_on() {
        let opts = SearchOptions::default().match_options();
        assert_eq!(opts.mode, SearchMode::Smart);
        assert!(opts.translit.heteronym);
        assert!(opts.translit.japanese_long_vowel);
        assert!(opts.translit.korean_choseong);
        assert_eq!(SearchOptions::default().max_results(), DEFAULT_MAX_RESULTS);
    }

    #[test]
    fn options_clamp_max_results() {
        let opts = SearchOptions {
            max_results: Some(0),
            ..SearchOptions::default()
        };
        assert_eq!(opts.max_results(), 1);
        let opts = SearchOptions {
            max_results: Some(usize::MAX),
            ..SearchOptions::default()
        };
        assert_eq!(opts.max_results(), MAX_MAX_RESULTS);
    }

    #[test]
    fn options_partial_override_keeps_other_defaults() {
        let opts = SearchOptions {
            mode: Some(SearchMode::Off),
            heteronym: Some(false),
            ..SearchOptions::default()
        };
        let resolved = opts.match_options();
        assert_eq!(resolved.mode, SearchMode::Off);
        assert!(!resolved.translit.heteronym);
        assert!(resolved.translit.japanese_long_vowel);
    }

    #[test]
    fn batch_transliterate_keeps_input_order() {
        let texts = vec![
            "撤销".to_string(),
            "vocal01".to_string(),
            "ボーカル".to_string(),
        ];
        let out = transliterate_batch(&texts, &SearchOptions::default());
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].compact, "chexiao");
        assert_eq!(out[1].compact, "vocal01");
        assert_eq!(out[2].compact, "bookaru");
    }
}
