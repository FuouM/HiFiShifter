use super::*;

fn t(source: &str) -> Translit {
    translit(source, &TranslitOptions::default())
}

fn no_heteronym() -> TranslitOptions {
    TranslitOptions {
        heteronym: false,
        ..TranslitOptions::default()
    }
}

#[test]
fn pinyin_full_and_initials() {
    let out = t("分割音频块");
    assert_eq!(out.compact, "fengeyinpinkuai");
    assert_eq!(out.initials, "fgypk");
    assert_eq!(out.script, Script::Han);
    assert!(out.has_cjk());
}

#[test]
fn pinyin_of_short_labels() {
    assert_eq!(t("撤销").compact, "chexiao");
    assert_eq!(t("撤销").initials, "cx");
    assert_eq!(t("打开文件").compact, "dakaiwenjian");
    assert_eq!(t("波形").compact, "boxing");
}

#[test]
fn umlaut_gets_both_spellings() {
    let out = t("绿");
    assert_eq!(out.compact, "lv");
    assert!(
        out.variants.iter().any(|v| v == "lu"),
        "变体: {:?}",
        out.variants
    );
}

#[test]
fn kana_romaji_and_consonant_skeleton() {
    let out = t("ひらがな");
    assert_eq!(out.compact, "hiragana");
    assert_eq!(out.initials, "hrgn");
    assert_eq!(out.script, Script::Kana);

    let out = t("カタカナ");
    assert_eq!(out.compact, "katakana");
}

#[test]
fn kana_long_vowel_variant() {
    let out = t("ボーカル");
    assert_eq!(out.compact, "bookaru");
    assert!(
        out.variants.iter().any(|v| v == "bokaru"),
        "变体: {:?}",
        out.variants
    );
    assert_eq!(out.initials, "bkr");
}

#[test]
fn japanese_kanji_falls_back_to_pinyin() {
    // wana_kana does not handle Han; the Han part falls back to pinyin (as Chinese users search).
    let out = t("波形表示");
    assert_eq!(out.compact, "boxingbiaoshi");
    assert_eq!(out.script, Script::Han);
}

#[test]
fn hangul_full_and_choseong() {
    let out = t("한국어");
    assert_eq!(out.compact, "hangukeo");
    assert_eq!(out.initials, "hg");
    assert_eq!(out.script, Script::Hangul);

    let out = t("볼륨");
    assert_eq!(out.compact, "bolryum");
    assert_eq!(out.initials, "br");
}

#[test]
fn ascii_is_preserved_and_folded() {
    let out = t("Vocal_Take01.WAV");
    assert_eq!(out.compact, "vocaltake01wav");
    assert_eq!(out.initials, "");
    assert_eq!(out.script, Script::Latin);
    assert!(!out.has_cjk());
}

#[test]
fn ascii_fast_path_matches_the_full_path() {
    // The fast path (`source.is_ascii()`) and the full path must give the same forms, or ASCII
    // and full-width names would behave differently.
    let fast = t("Vocal_Take01.WAV");
    let slow = t("Vocal_Take01.WAＶ"); // the last character is full-width
    assert_eq!(fast.compact, "vocaltake01wav");
    assert_eq!(slow.compact, "vocaltake01wav");
    assert_eq!(fast.script, Script::Latin);
}

#[test]
fn fullwidth_and_diacritics_fold() {
    assert_eq!(t("ＶＯＣＡＬ．ｗａｖ").compact, "vocalwav");
    assert_eq!(t("Étude").compact, "etude");
    assert_eq!(t("Ünïcödé").compact, "unicode");
    assert_eq!(t("ﬁle").compact, "file");
}

#[test]
fn mixed_script_concatenates() {
    let out = t("主歌_Vocal_01");
    assert_eq!(out.compact, "zhugevocal01");
    assert_eq!(out.initials, "zg");
    assert_eq!(out.latin, "主歌_vocal_01");
}

#[test]
fn heteronym_variants_are_capped() {
    let out = t("重做重做重做重做");
    assert!(out.variants.len() <= MAX_VARIANTS);
    let out = t("重做");
    assert!(
        out.variants.iter().any(|v| v == "chongzuo"),
        "变体: {:?}",
        out.variants
    );
}

#[test]
fn heteronym_can_be_disabled() {
    let out = translit("重做", &no_heteronym());
    assert_eq!(out.compact, "zhongzuo");
    assert!(
        !out.variants.iter().any(|v| v == "chongzuo"),
        "变体: {:?}",
        out.variants
    );
}

#[test]
fn empty_and_symbol_only_input() {
    let out = t("");
    assert_eq!(out.compact, "");
    assert_eq!(out.script, Script::Latin);
    let out = t("!!!");
    assert_eq!(out.compact, "");
}
