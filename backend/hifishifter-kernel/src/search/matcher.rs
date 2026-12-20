//! Match decision and tiered scoring between a query and the searched text.
//!
//! Tiers (highest first): literal, full-form prefix, full-form substring, initials exact /
//! prefix / subsequence, fuzzy subsequence (off by default).
//!
//! Design notes: docs/backend/hifishifter-kernel/search/matcher.md

use serde::{Deserialize, Serialize};

use super::translit::{fold_text, translit, Script, Translit, TranslitOptions};

/// Literal substring.
pub const SCORE_LITERAL: u8 = 8;
pub const SCORE_FULL_PREFIX: u8 = 7;
pub const SCORE_FULL_SUBSTRING: u8 = 6;
pub const SCORE_INITIALS_EXACT: u8 = 5;
pub const SCORE_INITIALS_PREFIX: u8 = 4;
pub const SCORE_INITIALS_SUBSEQ: u8 = 3;
/// Fuzzy subsequence of the full form (fuzzy mode only).
pub const SCORE_FUZZY: u8 = 2;

/// Minimum query length for full-form / initials matches (the literal tier is exempt).
const MIN_TRANSLIT_LEN: usize = 2;
const MIN_INITIALS_SUBSEQ_LEN: usize = 2;
/// Minimum query length for fuzzy matches.
const MIN_FUZZY_LEN: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SearchMode {
    Off,
    #[default]
    Smart,
    Fuzzy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MatchKind {
    Literal,
    Pinyin,
    Romaji,
    Choseong,
    Fuzzy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchInfo {
    pub kind: MatchKind,
    pub score: u8,
    /// The matched form (`zhuge` / `cx`), shown in the UI.
    pub form: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MatchOptions {
    pub mode: SearchMode,
    pub translit: TranslitOptions,
}

/// Precomputed forms of the query (computed once, compared with thousands of texts).
#[derive(Debug, Clone)]
pub struct Query {
    literal: String,
    compact: String,
    /// Initials form; a pure Latin query uses its compact form (so `cx` matches Chinese initials).
    initials: String,
    compacts: Vec<String>,
}

impl Query {
    pub fn new(raw: &str, opts: &MatchOptions) -> Self {
        let literal = fold_text(raw);
        let forms = translit(raw, &opts.translit);
        let initials = if forms.has_cjk() {
            forms.initials.clone()
        } else {
            forms.compact.clone()
        };
        let mut compacts = Vec::with_capacity(1 + forms.variants.len());
        compacts.push(forms.compact.clone());
        compacts.extend(forms.variants.iter().cloned());
        Self {
            literal,
            compact: forms.compact,
            initials,
            compacts,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.literal.is_empty()
    }

    fn compacts(&self) -> impl Iterator<Item = &str> {
        self.compacts.iter().map(String::as_str)
    }
}

/// Returns the highest-tier match of a text, or `None`.
pub fn match_translit(text: &Translit, query: &Query, mode: SearchMode) -> Option<MatchInfo> {
    if query.is_empty() {
        return None;
    }

    if text.latin.contains(query.literal.as_str()) {
        return Some(MatchInfo {
            kind: MatchKind::Literal,
            score: SCORE_LITERAL,
            form: query.literal.clone(),
        });
    }
    if mode == SearchMode::Off {
        return None;
    }

    let long_enough = query.compact.chars().count() >= MIN_TRANSLIT_LEN;

    // B/C: full-form prefix, then substring.
    if long_enough {
        for hay in text.compacts() {
            for needle in query.compacts() {
                if !needle.is_empty() && hay.starts_with(needle) {
                    return Some(MatchInfo {
                        kind: kind_for_full(text.script),
                        score: SCORE_FULL_PREFIX,
                        form: needle.to_string(),
                    });
                }
            }
        }
        for hay in text.compacts() {
            for needle in query.compacts() {
                if !needle.is_empty() && hay.contains(needle) {
                    return Some(MatchInfo {
                        kind: kind_for_full(text.script),
                        score: SCORE_FULL_SUBSTRING,
                        form: needle.to_string(),
                    });
                }
            }
        }
    }

    if !text.initials.is_empty() && query.initials.chars().count() >= MIN_TRANSLIT_LEN {
        let hay = text.initials.as_str();
        let needle = query.initials.as_str();
        if hay == needle {
            return Some(MatchInfo {
                kind: kind_for_initials(text.script),
                score: SCORE_INITIALS_EXACT,
                form: needle.to_string(),
            });
        }
        if hay.starts_with(needle) {
            return Some(MatchInfo {
                kind: kind_for_initials(text.script),
                score: SCORE_INITIALS_PREFIX,
                form: needle.to_string(),
            });
        }
        if needle.chars().count() >= MIN_INITIALS_SUBSEQ_LEN && is_subsequence(hay, needle) {
            return Some(MatchInfo {
                kind: kind_for_initials(text.script),
                score: SCORE_INITIALS_SUBSEQ,
                form: needle.to_string(),
            });
        }
    }

    if mode == SearchMode::Fuzzy
        && query.compact.chars().count() >= MIN_FUZZY_LEN
        && is_subsequence(&text.compact, &query.compact)
    {
        return Some(MatchInfo {
            kind: MatchKind::Fuzzy,
            score: SCORE_FUZZY,
            form: query.compact.clone(),
        });
    }

    None
}

/// A Latin text reaching the full-form tier is really a literal match ignoring separators.
fn kind_for_full(script: Script) -> MatchKind {
    match script {
        Script::Latin => MatchKind::Literal,
        Script::Han => MatchKind::Pinyin,
        Script::Kana => MatchKind::Romaji,
        Script::Hangul => MatchKind::Romaji,
    }
}

fn kind_for_initials(script: Script) -> MatchKind {
    match script {
        Script::Latin => MatchKind::Literal,
        Script::Han => MatchKind::Pinyin,
        Script::Kana => MatchKind::Romaji,
        Script::Hangul => MatchKind::Choseong,
    }
}

fn is_subsequence(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut hay_chars = hay.chars();
    needle.chars().all(|n| hay_chars.any(|h| h == n))
}

#[cfg(test)]
mod tests;
