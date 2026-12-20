use super::*;

fn opts(mode: SearchMode) -> MatchOptions {
    MatchOptions {
        mode,
        translit: TranslitOptions::default(),
    }
}

fn hit(text: &str, query: &str, mode: SearchMode) -> Option<MatchInfo> {
    let o = opts(mode);
    let q = Query::new(query, &o);
    let t = translit(text, &o.translit);
    match_translit(&t, &q, mode)
}

fn expect_score(text: &str, query: &str, mode: SearchMode, score: u8) -> MatchInfo {
    let info = hit(text, query, mode)
        .unwrap_or_else(|| panic!("{:?} 应命中 {:?}（mode={:?}）", query, text, mode));
    assert_eq!(
        info.score, score,
        "{:?} 命中 {:?} 的档位应为 {}，实际 {}（form={:?}）",
        query, text, score, info.score, info.form
    );
    info
}

#[test]
fn literal_beats_everything() {
    let info = expect_score("vocal01.wav", "vocal", SearchMode::Smart, SCORE_LITERAL);
    assert_eq!(info.kind, MatchKind::Literal);
    assert_eq!(info.form, "vocal");
}

#[test]
fn pinyin_full_hits_chinese_name() {
    let info = expect_score("主歌01.wav", "zhuge", SearchMode::Smart, SCORE_FULL_PREFIX);
    assert_eq!(info.kind, MatchKind::Pinyin);
    assert_eq!(info.form, "zhuge");

    expect_score(
        "主歌01.wav",
        "zhuge01",
        SearchMode::Smart,
        SCORE_FULL_PREFIX,
    );
}

#[test]
fn pinyin_substring_is_one_band_below_prefix() {
    expect_score(
        "翻唱主歌01.wav",
        "zhuge",
        SearchMode::Smart,
        SCORE_FULL_SUBSTRING,
    );
    expect_score("主歌01.wav", "zhuge", SearchMode::Smart, SCORE_FULL_PREFIX);
}

#[test]
fn initials_exact_and_prefix() {
    let info = expect_score("撤销.wav", "cx", SearchMode::Smart, SCORE_INITIALS_EXACT);
    assert_eq!(info.kind, MatchKind::Pinyin);
    assert_eq!(info.form, "cx");

    expect_score("主歌01.wav", "zg", SearchMode::Smart, SCORE_INITIALS_EXACT);
}

#[test]
fn initials_prefix_when_name_is_longer() {
    expect_score(
        "撤销并重做.wav",
        "cx",
        SearchMode::Smart,
        SCORE_INITIALS_PREFIX,
    );
}

#[test]
fn initials_subsequence() {
    // `fy` is not a prefix of the initials `fgypk` but occurs in order: this tier catches
    // abbreviations that skip middle characters.
    let info = expect_score(
        "分割音频块.wav",
        "fy",
        SearchMode::Smart,
        SCORE_INITIALS_SUBSEQ,
    );
    assert_eq!(info.kind, MatchKind::Pinyin);
    assert_eq!(info.form, "fy");
    // A prefix match still takes the higher tier.
    expect_score(
        "分割音频块.wav",
        "fg",
        SearchMode::Smart,
        SCORE_INITIALS_PREFIX,
    );
}

#[test]
fn separators_are_ignored_by_pinyin_band() {
    expect_score(
        "主歌_01_take.wav",
        "zhuge01",
        SearchMode::Smart,
        SCORE_FULL_PREFIX,
    );
    // Pure Latin text ignoring separators also takes the full-form tier but is still a literal
    // match.
    let info = expect_score(
        "vocal_take_01.wav",
        "vocaltake",
        SearchMode::Smart,
        SCORE_FULL_PREFIX,
    );
    assert_eq!(info.kind, MatchKind::Literal);
}

#[test]
fn single_char_query_does_not_use_translit_bands() {
    // Goal: searching `z` must not pull in half the disk.
    assert!(hit("主歌01.wav", "z", SearchMode::Smart).is_none());
    // The literal tier is unaffected.
    assert!(hit("zebra.wav", "z", SearchMode::Smart).is_some());
}

#[test]
fn japanese_kana_matches_romaji() {
    let info = expect_score(
        "ボーカル.wav",
        "bokaru",
        SearchMode::Smart,
        SCORE_FULL_PREFIX,
    );
    assert_eq!(info.kind, MatchKind::Romaji);

    let info = expect_score(
        "ボーカル.wav",
        "bkr",
        SearchMode::Smart,
        SCORE_INITIALS_EXACT,
    );
    assert_eq!(info.kind, MatchKind::Romaji);
    assert_eq!(info.form, "bkr");
}

#[test]
fn japanese_kana_matches_long_vowel_form() {
    // The main form bookaru does not contain bokaru; the long-vowel variant makes it match.
    expect_score(
        "ボーカル.wav",
        "bokaru",
        SearchMode::Smart,
        SCORE_FULL_PREFIX,
    );
}

#[test]
fn korean_choseong_matches() {
    let info = expect_score("한국어.wav", "hg", SearchMode::Smart, SCORE_INITIALS_EXACT);
    assert_eq!(info.kind, MatchKind::Choseong);
    assert_eq!(info.form, "hg");
}

#[test]
fn korean_full_romaji_matches() {
    expect_score(
        "한국어.wav",
        "hangukeo",
        SearchMode::Smart,
        SCORE_FULL_PREFIX,
    );
}

#[test]
fn fuzzy_only_in_fuzzy_mode() {
    assert!(hit("主歌01.wav", "zge", SearchMode::Smart).is_none());
    let info = expect_score("主歌01.wav", "zge", SearchMode::Fuzzy, SCORE_FUZZY);
    assert_eq!(info.kind, MatchKind::Fuzzy);
}

#[test]
fn fuzzy_requires_three_chars() {
    assert!(hit("主歌01.wav", "zg", SearchMode::Fuzzy).is_some());
    // Two characters in fuzzy mode take the initials tier, not the fuzzy tier.
    let info = hit("主歌01.wav", "zg", SearchMode::Fuzzy).unwrap();
    assert_ne!(info.kind, MatchKind::Fuzzy);
}

#[test]
fn off_mode_is_literal_only() {
    assert!(hit("主歌01.wav", "zhuge", SearchMode::Off).is_none());
    assert!(hit("主歌01.wav", "主歌", SearchMode::Off).is_some());
    assert!(hit("vocal01.wav", "vocal", SearchMode::Off).is_some());
}

#[test]
fn empty_query_never_matches() {
    assert!(hit("anything.wav", "", SearchMode::Smart).is_none());
    assert!(hit("anything.wav", "   ", SearchMode::Smart).is_none());
}

#[test]
fn chinese_query_matches_chinese_text_literally() {
    let info = expect_score("主歌01.wav", "主歌", SearchMode::Smart, SCORE_LITERAL);
    assert_eq!(info.kind, MatchKind::Literal);
}

#[test]
fn chinese_query_matches_latin_text_via_romanization() {
    // A query transliterated to romaji matches Latin file names (common in cross-language packs).
    expect_score(
        "bokaru_take.wav",
        "ボーカル",
        SearchMode::Smart,
        SCORE_FULL_PREFIX,
    );
}

#[test]
fn heteronym_variant_matches_other_reading() {
    // The main form of the Chinese for "redo" is zhongzuo; the heteronym variant also matches
    // chongzuo.
    expect_score("重做.wav", "chongzuo", SearchMode::Smart, SCORE_FULL_PREFIX);
}

#[test]
fn score_ordering_is_strictly_descending() {
    let table = [
        SCORE_LITERAL,
        SCORE_FULL_PREFIX,
        SCORE_FULL_SUBSTRING,
        SCORE_INITIALS_EXACT,
        SCORE_INITIALS_PREFIX,
        SCORE_INITIALS_SUBSEQ,
        SCORE_FUZZY,
    ];
    for pair in table.windows(2) {
        assert!(pair[0] > pair[1], "档位必须严格递减: {:?}", table);
    }
}

#[test]
fn is_subsequence_basics() {
    assert!(is_subsequence("fgypk", "fg"));
    assert!(is_subsequence("fgypk", "fk"));
    assert!(!is_subsequence("fgypk", "gf"));
    assert!(!is_subsequence("", "a"));
    assert!(is_subsequence("abc", ""));
}
