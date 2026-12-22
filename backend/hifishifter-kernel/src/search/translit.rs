//! CJK to Latin transliteration: Han to pinyin, kana to romaji, hangul to decomposed jamo.
//!
//! Pure functions, no IO, no state: `translit()` takes a string and switches and returns a
//! [`Translit`].
//!
//! Design notes: docs/backend/hifishifter-kernel/search/translit.md

use pinyin::{ToPinyin, ToPinyinMulti};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use wana_kana::ConvertJapanese;

/// Cap on heteronym combinations: the count is the product of the readings per character and
/// grows exponentially without a cap; 8 covers real file names and bounds the worst case at 8x
/// matching cost.
pub const MAX_VARIANTS: usize = 8;

/// Transliteration switches; the three have independent costs and benefits, so they stay separate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslitOptions {
    /// Heteronyms: register every reading of a character (e.g. `zhong` / `chong`) as a candidate.
    pub heteronym: bool,
    /// Lenient Japanese long vowel: `bokaru` also matches the long-vowel form of "bookaru" (the
    /// mark becomes `o`, which users often omit).
    pub japanese_long_vowel: bool,
    /// Korean choseong: register the initial-consonant string of hangul (`hg`) as a searchable
    /// form.
    pub korean_choseong: bool,
}

impl Default for TranslitOptions {
    fn default() -> Self {
        Self {
            heteronym: true,
            japanese_long_vowel: true,
            korean_choseong: true,
        }
    }
}

/// Dominant script of a text; only used to name a match (pinyin / romaji ...), not for matching.
/// Priority Kana > Han > Hangul: Japanese names mix Han and kana but users read the kana sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Script {
    #[default]
    Latin,
    Han,
    Kana,
    Hangul,
}

/// Searchable forms of a text. Every field is another spelling of the same content, not a
/// different strategy; `matcher.rs` consumes them tier by tier.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Translit {
    /// Folded original: NFKC + combining marks removed + lowercase, CJK kept as is. Used by the
    /// literal tier so a typed original is not disturbed by transliteration guesses.
    pub latin: String,
    /// Full form joined with all non-alphanumerics removed (`zhuge01wav`), so separators such as
    /// underscores are no obstacle.
    pub compact: String,
    /// Initials: pinyin initials for Han (`cx`), consonant skeleton for kana (`bkr`), choseong for
    /// hangul (`hg`); non-CJK characters do not take part.
    pub initials: String,
    /// Alternate full forms: heteronym variants, the `u` spelling of u-umlaut, the Japanese
    /// long-vowel-omitted form. Excludes `compact` itself (iterate with [`Translit::compacts`]).
    pub variants: Vec<String>,
    /// Dominant script.
    pub script: Script,
}

impl Translit {
    /// Whether it contains CJK / kana / hangul (pure ASCII takes the literal fast path).
    pub fn has_cjk(&self) -> bool {
        self.script != Script::Latin
    }

    /// Iterates all full forms (main form first).
    pub fn compacts(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.compact.as_str()).chain(self.variants.iter().map(String::as_str))
    }
}

fn is_han(c: char) -> bool {
    matches!(c,
        '\u{3400}'..='\u{4DBF}'   // CJK extension A
        | '\u{4E00}'..='\u{9FFF}' // CJK basic block
        | '\u{F900}'..='\u{FAFF}' // CJK compatibility ideographs
        | '\u{20000}'..='\u{2FA1F}' // extension B and later
    )
}

fn is_kana(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{309F}'   // hiragana
        | '\u{30A0}'..='\u{30FF}' // katakana (incl. the long-vowel mark)
        | '\u{31F0}'..='\u{31FF}' // katakana phonetic extensions
        | '\u{FF66}'..='\u{FF9D}' // half-width katakana
    )
}

fn is_hangul(c: char) -> bool {
    matches!(c, '\u{AC00}'..='\u{D7A3}')
}

/// Hangul initial consonants (19); the silent initial is the empty string.
const HANGUL_LEAD: [&str; 19] = [
    "g", "kk", "n", "d", "tt", "r", "m", "b", "pp", "s", "ss", "", "j", "jj", "c", "k", "t", "p",
    "h",
];
/// Hangul vowels (21).
const HANGUL_VOWEL: [&str; 21] = [
    "a", "ae", "ya", "yae", "eo", "e", "yeo", "ye", "o", "wa", "wae", "oe", "yo", "u", "weo", "we",
    "wi", "yu", "eu", "yi", "i",
];
/// Hangul final consonants (28); `""` = no final.
const HANGUL_TAIL: [&str; 28] = [
    "", "k", "kk", "ks", "n", "nj", "nh", "d", "l", "lg", "lm", "lb", "ls", "lt", "lp", "lh", "m",
    "b", "bs", "s", "ss", "ng", "j", "c", "k", "t", "p", "h",
];

/// Hangul syllable to full form (initial + vowel + final).
fn hangul_full(c: char) -> String {
    let base = c as u32 - 0xAC00;
    let lead = (base / (21 * 28)) as usize;
    let vowel = ((base % (21 * 28)) / 28) as usize;
    let tail = (base % 28) as usize;
    format!(
        "{}{}{}",
        HANGUL_LEAD[lead], HANGUL_VOWEL[vowel], HANGUL_TAIL[tail]
    )
}

/// Hangul syllable to its initial consonant.
fn hangul_lead(c: char) -> &'static str {
    let base = c as u32 - 0xAC00;
    HANGUL_LEAD[(base / (21 * 28)) as usize]
}

/// The two input spellings of u-umlaut: `v` on a pinyin keyboard, or plain `u`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UmlautStyle {
    V,
    U,
}

/// Whole-string folding: NFKC, lowercase, NFD, remove combining marks (NFKC handles full-width
/// and ligatures, NFD removes diacritics). Side effect: u-umlaut is stripped to `u`, so the pinyin
/// side replaces it with `v`/`u` **before** calling this (see [`romanize`]).
pub fn fold_text(s: &str) -> String {
    s.nfkc()
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect()
}

/// Single-character folding, for assembling the compact form per character.
fn fold_char(c: char) -> String {
    fold_text(&c.to_string())
}

/// Transliterates a text.
pub fn translit(source: &str, opts: &TranslitOptions) -> Translit {
    // Pure-ASCII fast path: most file names in a directory walk take it (NFKC is the identity on
    // ASCII, per-char folding would be slower).
    if source.is_ascii() {
        let mut latin = String::with_capacity(source.len());
        let mut compact = String::with_capacity(source.len());
        for c in source.chars() {
            let lower = c.to_ascii_lowercase();
            latin.push(lower);
            if lower.is_ascii_alphanumeric() {
                compact.push(lower);
            }
        }
        return Translit {
            latin,
            compact,
            initials: String::new(),
            variants: Vec::new(),
            script: Script::Latin,
        };
    }

    let primary = romanize(source, opts, UmlautStyle::V);

    let mut variants: Vec<String> = Vec::new();
    let mut push = |candidate: String| {
        if candidate != primary.compact
            && !candidate.is_empty()
            && !variants.contains(&candidate)
            && variants.len() < MAX_VARIANTS
        {
            variants.push(candidate);
        }
    };

    // u-umlaut: the main form is `lv` (IME habit), plus `lu` for the other group of users.
    if primary.has_umlaut {
        push(romanize(source, opts, UmlautStyle::U).compact);
    }

    // Japanese long vowel: `bookaru` is often typed as `bokaru`; strip the mark and
    // transliterate again instead of guessing which vowel to delete.
    if opts.japanese_long_vowel && source.contains('\u{30FC}') {
        let stripped: String = source.chars().filter(|c| *c != '\u{30FC}').collect();
        push(romanize(&stripped, opts, UmlautStyle::V).compact);
    }

    if opts.heteronym {
        for candidate in heteronym_variants(source) {
            push(candidate);
        }
    }

    Translit {
        latin: fold_text(source),
        compact: primary.compact,
        initials: primary.initials,
        variants,
        script: primary.script,
    }
}

/// Intermediate result of per-character transliteration.
struct Romanized {
    compact: String,
    initials: String,
    script: Script,
    has_umlaut: bool,
}

/// Per-character transliteration: Han to pinyin, kana to romaji (a continuous run in one
/// conversion), hangul decomposed, everything else folded keeping alphanumerics.
fn romanize(source: &str, opts: &TranslitOptions, umlaut: UmlautStyle) -> Romanized {
    let chars: Vec<char> = source.chars().collect();
    let mut compact = String::with_capacity(source.len() * 2);
    let mut initials = String::new();
    let mut has_umlaut = false;
    let mut has_han = false;
    let mut has_kana = false;
    let mut has_hangul = false;

    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if is_han(ch) {
            has_han = true;
            if let Some(p) = ch.to_pinyin() {
                let syllable = p.plain();
                push_syllable(&mut compact, syllable, umlaut, &mut has_umlaut);
                if let Some(first) = syllable.chars().next() {
                    initials.push(first);
                }
            }
            i += 1;
        } else if is_kana(ch) {
            has_kana = true;
            // Convert a kana run at once: wana_kana takes &str and per-char calls multiply the
            // tokenising cost.
            let mut run = String::new();
            while i < chars.len() && is_kana(chars[i]) {
                run.push(chars[i]);
                i += 1;
            }
            // Normalise half-width katakana to full-width first, or they pass through untouched.
            let normalized: String = run.nfkc().collect();
            let romaji = normalized.to_romaji();
            push_alnum(&mut compact, &romaji);
            // The kana "initials" = consonant skeleton (`bkr`); independent of the Korean choseong
            // switch (turning it off would break Japanese abbreviation search).
            push_consonant_skeleton(&mut initials, &romaji);
        } else if is_hangul(ch) {
            has_hangul = true;
            push_syllable(&mut compact, &hangul_full(ch), umlaut, &mut has_umlaut);
            if opts.korean_choseong {
                initials.push_str(hangul_lead(ch));
            }
            i += 1;
        } else {
            let folded = fold_char(ch);
            for c in folded.chars() {
                if c.is_alphanumeric() {
                    compact.push(c);
                }
            }
            i += 1;
        }
    }

    let script = if has_kana {
        Script::Kana
    } else if has_han {
        Script::Han
    } else if has_hangul {
        Script::Hangul
    } else {
        Script::Latin
    };

    Romanized {
        compact,
        initials,
        script,
        has_umlaut,
    }
}

/// Appends a syllable, handling u-umlaut as needed.
fn push_syllable(out: &mut String, syllable: &str, umlaut: UmlautStyle, has_umlaut: &mut bool) {
    if syllable.contains('ü') {
        *has_umlaut = true;
        let replacement = match umlaut {
            UmlautStyle::V => 'v',
            UmlautStyle::U => 'u',
        };
        for c in syllable.chars() {
            if c == 'ü' {
                out.push(replacement);
            } else if c.is_alphanumeric() {
                out.push(c);
            }
        }
    } else {
        push_alnum(out, syllable);
    }
}

/// Appends already-Latin text, keeping only alphanumerics (separators are dropped in compact).
fn push_alnum(out: &mut String, text: &str) {
    for c in text.chars() {
        if c.is_alphanumeric() {
            out.push(c);
        }
    }
}

/// Japanese consonant skeleton (`bookaru` to `bkr`): delete vowels instead of taking the first
/// letter of each kana, because the long-vowel mark and contracted sounds break syllable
/// alignment; it also matches IME consonant-search habits.
fn push_consonant_skeleton(out: &mut String, romaji: &str) {
    for c in romaji.chars() {
        if c.is_ascii_alphabetic() && !matches!(c, 'a' | 'e' | 'i' | 'o' | 'u') {
            out.push(c);
        }
    }
}

/// Heteronym combinations (truncated to [`MAX_VARIANTS`], the first is the all-first-reading
/// form), returned in compact form so they can be deduplicated against `Translit::compact`.
fn heteronym_variants(source: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![String::new()];
    for ch in source.chars() {
        let alts = roman_alternatives(ch);
        if alts.len() == 1 {
            let only = &alts[0];
            for s in out.iter_mut() {
                s.push_str(only);
            }
            continue;
        }
        let mut next: Vec<String> = Vec::with_capacity(out.len() * alts.len());
        'outer: for prefix in &out {
            for alt in &alts {
                let mut s = prefix.clone();
                s.push_str(alt);
                next.push(s);
                if next.len() >= MAX_VARIANTS {
                    break 'outer;
                }
            }
        }
        out = next;
    }
    out
}

/// Candidate transliterations of one character (compact form); a non-CJK character gives one.
fn roman_alternatives(ch: char) -> Vec<String> {
    if is_han(ch) {
        let mut out: Vec<String> = Vec::new();
        if let Some(multi) = ch.to_pinyin_multi() {
            for p in multi {
                let plain = p.plain();
                if plain.contains('ü') {
                    // Register both spellings of u-umlaut: lv / lu.
                    for style in [UmlautStyle::V, UmlautStyle::U] {
                        let mut s = String::new();
                        let mut dummy = false;
                        push_syllable(&mut s, plain, style, &mut dummy);
                        if !out.contains(&s) {
                            out.push(s);
                        }
                    }
                } else if !out.iter().any(|existing| existing == plain) {
                    out.push(plain.to_string());
                }
            }
        }
        if out.is_empty() {
            out.push(ch.to_string());
        }
        out.truncate(3);
        out
    } else if is_kana(ch) {
        let normalized: String = ch.to_string().nfkc().collect();
        vec![normalized
            .to_romaji()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect()]
    } else if is_hangul(ch) {
        // Hangul has no heteronyms; choseong is a separate form (`initials`) and must not mix into
        // the full-form variants, or `hg` would match at the high full-prefix tier.
        vec![hangul_full(ch)]
    } else {
        let folded = fold_char(ch);
        vec![folded.chars().filter(|c| c.is_alphanumeric()).collect()]
    }
}

#[cfg(test)]
mod tests;
