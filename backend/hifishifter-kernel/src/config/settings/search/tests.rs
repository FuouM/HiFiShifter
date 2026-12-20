use crate::config::UiSettings;

#[test]
fn search_settings_default_to_smart_and_all_translit_on() {
    let settings = UiSettings::default();
    assert!(settings.search.translit);
    assert_eq!(settings.search.mode, "smart");
    assert!(settings.search.heteronym);
    assert!(settings.search.japanese_long_vowel);
    assert!(settings.search.korean_choseong);
    assert!(!settings.search.show_match_reason);
}

#[test]
fn search_settings_round_trip_and_tolerate_partial_json() {
    // The frontend always sends everything, but old configs lack this entry: fill the default
    // instead of failing (a failure would reset the whole `UiSettings`).
    let settings: UiSettings = serde_json::from_value(serde_json::json!({
        "search": { "mode": "fuzzy", "koreanChoseong": false }
    }))
    .expect("partial search settings must deserialize");
    assert_eq!(settings.search.mode, "fuzzy");
    assert!(!settings.search.korean_choseong);
    assert!(settings.search.translit);
    assert!(settings.search.heteronym);

    let encoded = serde_json::to_value(&settings).expect("serialize");
    assert_eq!(encoded["search"]["mode"], serde_json::json!("fuzzy"));
}
