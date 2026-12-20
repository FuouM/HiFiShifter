//! Search matching settings.
//!
//! Design notes: docs/backend/hifishifter-kernel/config/settings/search.md

use crate::config::defaults::{default_false_value, default_true_value};

fn default_search_mode() -> String {
    "smart".to_string()
}

/// Search matching settings (persisted as `ui.search` in `app_config.json`). The master
/// switch and the mode are separate fields, and `mode` is a string (see the docs page).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SearchSettings {
    /// Master switch of transliteration matching (default on); off equals `mode = "off"`.
    #[serde(default = "default_true_value")]
    pub translit: bool,
    /// `"off"` / `"smart"` (default) / `"fuzzy"`.
    #[serde(default = "default_search_mode")]
    pub mode: String,
    #[serde(default = "default_true_value")]
    pub heteronym: bool,
    /// Lenient Japanese long-vowel matching (default on): `bokaru` also hits the katakana
    /// spelling of "vocal".
    #[serde(default = "default_true_value")]
    pub japanese_long_vowel: bool,
    #[serde(default = "default_true_value")]
    pub korean_choseong: bool,
    #[serde(default = "default_false_value")]
    pub show_match_reason: bool,
}

impl Default for SearchSettings {
    fn default() -> Self {
        Self {
            translit: true,
            mode: default_search_mode(),
            heteronym: true,
            japanese_long_vowel: true,
            korean_choseong: true,
            show_match_reason: false,
        }
    }
}

#[cfg(test)]
mod tests;
