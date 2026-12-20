use super::{acquire_config_file_lock, UiSettings};
use crate::time_stretch::UserStretchAlgorithm;

/// **The frontend's 23 MIDI fields must round-trip unchanged.** The layer is pass-through
/// storage; a field-table mismatch shows up as "the lane stack is gone after restart" with no
/// log line (plan section 0.5: 15 of 24 fields were once dropped silently on every save).
#[test]
fn every_frontend_midi_field_survives_a_save_and_load() {
    let payload = serde_json::json!({
        "grid": "1/16",
        "snapEnabled": true,
        "swingEnabled": true,
        "swingPercent": 25.0,
        "noteLength": "1/8",
        "defaultVelocity": 96,
        "defaultChannel": 2,
        "showGhosts": true,
        "followArrangeGrid": false,
        "auditionEnabled": false,
        "auditionWhileEditing": false,
        "followSelection": true,
        "lanes": [{ "id": "lane-1", "heightPx": 96 }],
        "laneVisible": false,
        "scaleSnap": true,
        "highlightTakeDiff": true,
        "noteColorMode": "velocity",
        "noteLabels": "channel",
        "lastAudibleChannels": 5,
        "visibleChannels": 3,
        "previewFollowsChannelFilter": false,
        "snapTargets": { "grid": true, "contentEnd": false, "playhead": true, "note": true },
        "rulerUnit": "barBeats"
    });
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "midiEditor": payload.clone() }))
            .expect("配置必须能读");
    let back = serde_json::to_value(&settings).expect("配置必须能写");
    assert_eq!(back["midiEditor"], payload, "23 个字段必须一个不少地回来");
}

/// Fields the frontend adds **tomorrow** must not be lost either (`extra` is the fallback);
/// this pins "the next added field will not repeat the defect".
#[test]
fn unknown_midi_fields_are_preserved() {
    let payload = serde_json::json!({ "grid": "1/16", "brandNewField": { "a": 1 } });
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "midiEditor": payload.clone() }))
            .expect("配置必须能读");
    let back = serde_json::to_value(&settings).expect("配置必须能写");
    assert_eq!(
        back["midiEditor"]["brandNewField"],
        serde_json::json!({ "a": 1 })
    );
}

/// A `lanes` / `snapTargets` never written must not grow a value out of nowhere: absence, not
/// a default, because an empty array written back would read as "the user cleared the stack".
#[test]
fn absent_midi_shapes_stay_absent() {
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "midiEditor": { "grid": "1/8" } }))
            .expect("配置必须能读");
    let back = serde_json::to_value(&settings).expect("配置必须能写");
    assert!(back["midiEditor"].get("lanes").is_none());
    assert!(back["midiEditor"].get("snapTargets").is_none());
    assert_eq!(back["midiEditor"]["grid"], serde_json::json!("1/8"));
    // while absent boolean / number fields are filled with defaults (the frontend factory values).
    assert_eq!(back["midiEditor"]["laneVisible"], serde_json::json!(true));
    assert_eq!(
        back["midiEditor"]["noteColorMode"],
        serde_json::json!("channel")
    );
    assert_eq!(
        back["midiEditor"]["visibleChannels"],
        serde_json::json!(0xffff)
    );
}

/// MIDI imported from REAPER is a **pitch source** by default, and the old string setting
/// migrates one way. The default decides how an old .rpp opens, so it is pinned.
#[test]
fn reaper_midi_import_defaults_to_a_pitch_source() {
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({})).expect("空配置必须能读");
    assert!(settings.timeline_snap.reaper_midi_import_pitch_source());
    assert!(settings
        .timeline_snap
        .legacy_reaper_midi_import_role
        .is_none());

    let explicit: UiSettings = serde_json::from_value(serde_json::json!({
        "timelineSnap": { "reaperMidiImportPitchSource": false }
    }))
    .expect("显式配置必须能读");
    assert!(!explicit.timeline_snap.reaper_midi_import_pitch_source());

    let mut legacy: UiSettings = serde_json::from_value(serde_json::json!({
        "timelineSnap": { "reaperMidiImportRole": "midi_take" }
    }))
    .expect("旧配置必须能读");
    legacy.timeline_snap.normalize();
    assert!(!legacy.timeline_snap.reaper_midi_import_pitch_source());
    assert!(legacy
        .timeline_snap
        .legacy_reaper_midi_import_role
        .is_none());

    for role in ["pitch_reference", "nonsense"] {
        let mut legacy: UiSettings = serde_json::from_value(serde_json::json!({
            "timelineSnap": { "reaperMidiImportRole": role }
        }))
        .expect("旧配置必须能读");
        legacy.timeline_snap.normalize();
        assert!(
            legacy.timeline_snap.reaper_midi_import_pitch_source(),
            "{role}"
        );
    }

    let mut migrated: UiSettings = serde_json::from_value(serde_json::json!({
        "timelineSnap": { "reaperMidiImportRole": "midi_take" }
    }))
    .expect("旧配置必须能读");
    migrated.timeline_snap.normalize();
    let written = serde_json::to_value(&migrated).unwrap();
    assert!(written["timelineSnap"]
        .get("reaperMidiImportRole")
        .is_none());
    assert_eq!(
        written["timelineSnap"]["reaperMidiImportPitchSource"],
        serde_json::json!(false)
    );
}

/// Old and new configs must both deserialize with a `dockPlugin` key (old files lack it).
#[test]
fn a_config_without_the_plugin_layout_still_loads() {
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "autoCrossfade": false }))
            .expect("旧配置必须能读");
    assert!(settings.dock_plugin.is_null());
}

/// An old config (factory 0.5 s duration bound serialized, no policyVersion) must be migrated.
#[test]
fn legacy_duration_floor_is_migrated_away() {
    let mut s = super::RenderCacheSettings {
        min_clip_secs: 0.5,
        policy_version: 0,
        ..Default::default()
    };
    s.migrate_admission_policy();
    assert_eq!(s.min_clip_secs, 0.0, "旧出厂时长下限必须被清掉");
    assert_eq!(s.policy_version, super::RENDER_CACHE_POLICY_VERSION);
}

/// Other duration values the user set deliberately are not affected by the migration.
#[test]
fn migration_leaves_deliberate_values_alone() {
    let mut s = super::RenderCacheSettings {
        min_clip_secs: 2.5,
        policy_version: 0,
        ..Default::default()
    };
    s.migrate_admission_policy();
    assert_eq!(s.min_clip_secs, 2.5, "非旧默认值不得被重置");
}

/// The migration is idempotent: once the version advanced nothing changes. This is what lets a
/// later explicit return to 0.5 survive (saving carries the version).
#[test]
fn migration_is_idempotent_and_respects_later_choices() {
    let mut s = super::RenderCacheSettings {
        min_clip_secs: 0.5,
        policy_version: 0,
        ..Default::default()
    };
    s.migrate_admission_policy();
    assert_eq!(s.min_clip_secs, 0.0);

    s.min_clip_secs = 0.5;
    s.migrate_admission_policy();
    assert_eq!(s.min_clip_secs, 0.5, "已迁移过的配置不得再次被重置");
}

/// A stored config with the old factory tolerance (0.1%) is raised to the new default (1%).
#[test]
fn legacy_default_tolerance_is_raised_to_the_new_default() {
    let mut p = super::ChannelImportPolicy {
        tolerance: super::LEGACY_DEFAULT_TOLERANCE,
        tolerance_version: 0,
        ..Default::default()
    };
    p.migrate_tolerance();
    assert_eq!(
        p.tolerance,
        crate::stereo_detect::DEFAULT_TOLERANCE,
        "旧默认容差应当被抬到新默认值"
    );
    assert_eq!(p.tolerance_version, super::CHANNEL_TOLERANCE_VERSION);
}

/// Other tolerances the user set deliberately are not affected by the migration.
#[test]
fn tolerance_migration_leaves_deliberate_values_alone() {
    let mut p = super::ChannelImportPolicy {
        tolerance: 0.05,
        tolerance_version: 0,
        ..Default::default()
    };
    p.migrate_tolerance();
    assert_eq!(p.tolerance, 0.05, "非旧默认值不得被改写");
}

/// Idempotent: after the version advanced nothing changes, so an explicit return to 0.1% survives.
#[test]
fn tolerance_migration_is_idempotent_and_respects_later_choices() {
    let mut p = super::ChannelImportPolicy {
        tolerance: super::LEGACY_DEFAULT_TOLERANCE,
        tolerance_version: 0,
        ..Default::default()
    };
    p.migrate_tolerance();
    assert_eq!(p.tolerance, crate::stereo_detect::DEFAULT_TOLERANCE);

    p.tolerance = super::LEGACY_DEFAULT_TOLERANCE;
    p.migrate_tolerance();
    assert_eq!(
        p.tolerance,
        super::LEGACY_DEFAULT_TOLERANCE,
        "已迁移过的配置不得再次被改写"
    );
}

/// The migration marker must pass `normalized()` unchanged, or every read/write would erase it
/// and an explicit return to the old value would be reset on the next load.
#[test]
fn normalized_preserves_the_tolerance_migration_marker() {
    let p = super::ChannelImportPolicy {
        tolerance: super::LEGACY_DEFAULT_TOLERANCE,
        tolerance_version: super::CHANNEL_TOLERANCE_VERSION,
        ..Default::default()
    };
    assert_eq!(
        p.normalized().tolerance_version,
        super::CHANNEL_TOLERANCE_VERSION
    );
}

/// A stored app_config.json (no migration marker) is raised to the new default at the read
/// boundary.
#[test]
fn legacy_config_file_tolerance_is_migrated_on_load() {
    let ui: super::UiSettings = serde_json::from_value(serde_json::json!({
        "channelImportPolicy": {
            "mode": "smart",
            "windowSec": 0.25,
            "windowCount": 12,
            "tolerance": 0.001,
            "monoTargetMode": 2
        }
    }))
    .expect("legacy ui settings must parse");
    assert_eq!(
        ui.channel_import_policy.tolerance_version, 0,
        "旧配置无标记"
    );
    let mut cfg = super::AppConfig::default();
    cfg.ui = ui;
    cfg.ui.channel_import_policy.migrate_tolerance();
    assert_eq!(
        cfg.ui.channel_import_policy.tolerance,
        crate::stereo_detect::DEFAULT_TOLERANCE,
        "旧配置里的 0.001 必须被抬到 1%"
    );
}

/// The factory default is "no duration lower bound".
#[test]
fn factory_default_has_no_duration_floor() {
    let s = super::RenderCacheSettings::default();
    assert_eq!(s.min_clip_secs, 0.0);
    assert_eq!(s.min_entry_kb, 4);
    assert_eq!(s.min_entry_bytes(), 4 * 1024);
}

/// End-to-end migration: a real old config file (`minClipSecs: 0.5`, no `policyVersion`, no
/// `minEntryKb`) must end at "no duration bound, byte bound 4 KB" after serde defaults + the
/// read-boundary migration. Covers the **deserialization path**, which a hand-built struct
/// cannot test.
#[test]
fn legacy_config_file_migrates_on_load() {
    let dir = std::env::temp_dir().join(format!(
        "hifishifter_config_migration_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(
        dir.join("app_config.json"),
        r#"{"ui":{"renderCache":{"enabled":true,"minClipSecs":0.5}}}"#,
    )
    .expect("write legacy config");

    let ui = super::load_ui_settings(&dir);
    assert_eq!(
        ui.render_cache.min_clip_secs, 0.0,
        "旧出厂时长下限必须被迁移掉"
    );
    assert_eq!(ui.render_cache.min_entry_kb, 4, "缺失的字节下限取出厂值");
    assert_eq!(
        ui.render_cache.policy_version,
        super::RENDER_CACHE_POLICY_VERSION
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn channel_import_policy_default_is_smart() {
    let p = super::ChannelImportPolicy::default();
    assert_eq!(p.mode, "smart");
    assert!(p.is_smart());
    assert!(!p.is_off());
    assert_eq!(p.mono_target_mode, 2);
    assert_eq!(
        p.tolerance,
        crate::stereo_detect::DEFAULT_TOLERANCE,
        "默认容差取判定模块的默认值（满幅 1%）"
    );
}

#[test]
fn channel_import_policy_normalizes_out_of_range_values() {
    let p = super::ChannelImportPolicy {
        mode: "bogus".into(),
        window_sec: 999.0,
        window_count: 99_999,
        tolerance: 5.0,
        mono_target_mode: 7,
        ..Default::default()
    };
    let n = p.normalized();
    assert_eq!(n.mode, "smart", "非法枚举回落默认");
    assert!(n.window_sec <= 5.0 && n.window_sec >= 0.05);
    assert_eq!(n.window_count, 256);
    assert!(n.tolerance <= 1.0);
    assert_eq!(n.mono_target_mode, 2, "7 不在 {{2,3,4}} → 回落 2");
}

#[test]
fn channel_import_policy_keeps_valid_values() {
    let p = super::ChannelImportPolicy {
        mode: "alwaysMono".into(),
        window_sec: 1.0,
        window_count: 4,
        tolerance: 1e-4,
        mono_target_mode: 3,
        ..Default::default()
    };
    let n = p.normalized();
    assert_eq!(n.mode, "alwaysMono");
    assert_eq!(n.window_sec, 1.0);
    assert_eq!(n.window_count, 4);
    assert_eq!(n.mono_target_mode, 3);
    assert_eq!(n.tolerance, 1e-4);
}

#[test]
fn channel_import_policy_handles_non_finite_numbers() {
    let p = super::ChannelImportPolicy {
        window_sec: f64::NAN,
        tolerance: f32::NAN,
        ..Default::default()
    };
    let n = p.normalized();
    assert_eq!(n.window_sec, 0.25);
    assert_eq!(n.tolerance, crate::stereo_detect::DEFAULT_TOLERANCE);
}

#[test]
fn channel_import_policy_detect_options_mirror_policy() {
    let p = super::ChannelImportPolicy {
        window_sec: 0.5,
        window_count: 3,
        tolerance: 1e-5,
        ..Default::default()
    };
    let o = p.detect_options();
    assert_eq!(o.window_sec, 0.5);
    assert_eq!(o.window_count, 3);
    assert_eq!(o.tolerance, 1e-5);
}

#[test]
fn explicit_scan_always_detects_regardless_of_the_import_mode() {
    // Regression: the explicit scan command once used the import policy's mode directly:
    // `off` made it a silent no-op and `alwaysMono` folded true stereo indiscriminately.
    for mode in ["off", "alwaysMono", "smart"] {
        let policy = super::ChannelImportPolicy {
            mode: mode.into(),
            mono_target_mode: 3,
            tolerance: 1e-2,
            ..Default::default()
        }
        .normalized();
        let scan = policy.for_explicit_scan();
        assert!(scan.is_smart(), "{mode}: 显式扫描必须按检测语义执行");
        assert!(!scan.is_off());
        // The user's tuned parameters stay: only the decision semantics change.
        assert_eq!(scan.mono_target_mode, 3, "{mode}: 目标模式必须保留");
        assert_eq!(scan.tolerance, 1e-2, "{mode}: 容差必须保留");
    }
}

/// Unvoiced-frame fill policy: default `bridge`, lenient parsing, `get` reflects `set` at once.
#[test]
fn unvoiced_pitch_policy_defaults_and_parses_loosely() {
    let _guard = super::channel_policy_test_guard();
    let original = super::unvoiced_pitch_policy();
    assert_eq!(
        super::default_unvoiced_pitch_policy(),
        "bridge",
        "缺省档位必须是 bridge（唯一被论证过的折中）"
    );
    for (text, expected) in [
        ("zero", crate::pitch_bridge::UnvoicedFill::Zero),
        ("HOLD", crate::pitch_bridge::UnvoicedFill::Hold),
        (" dry ", crate::pitch_bridge::UnvoicedFill::Dry),
        ("bridge", crate::pitch_bridge::UnvoicedFill::Bridge),
        // A one-letter typo in a hand edit must neither fail the whole load nor switch level.
        ("brodge", crate::pitch_bridge::UnvoicedFill::Bridge),
        ("", crate::pitch_bridge::UnvoicedFill::Bridge),
    ] {
        super::set_unvoiced_pitch_policy(text);
        assert_eq!(
            super::unvoiced_pitch_policy(),
            expected,
            "配置值 {text:?} 解析错"
        );
    }
    super::set_unvoiced_pitch_policy(original.as_name());
}

/// An old config (no such key) must land on `bridge`, not an empty string or `zero`: `zero` is
/// today's behaviour (the feature would not appear shipped) and an empty string is no level.
#[test]
fn a_config_without_the_unvoiced_policy_key_defaults_to_bridge() {
    let settings: super::UiSettings = serde_json::from_str("{}").expect("deserialize");
    assert_eq!(settings.unvoiced_pitch_policy, "bridge");
    assert_eq!(
        settings.unvoiced_pitch_policy,
        super::UiSettings::default().unvoiced_pitch_policy,
        "serde 缺省与 Default 必须一致"
    );
}

#[test]
fn process_level_policy_round_trips_and_normalizes() {
    let _guard = super::channel_policy_test_guard();
    let original = super::channel_import_policy();
    super::set_channel_import_policy(&super::ChannelImportPolicy {
        mode: "off".into(),
        window_sec: 12345.0,
        ..Default::default()
    });
    let read = super::channel_import_policy();
    assert_eq!(read.mode, "off");
    assert!(read.window_sec <= 5.0, "写入时即规范化");
    super::set_channel_import_policy(&original);
}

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

#[test]
fn ui_settings_defaults_to_signalsmith_and_hifigan_mel_stretch_on() {
    let settings = UiSettings::default();
    assert_eq!(
        settings.default_stretch_algorithm,
        UserStretchAlgorithm::Signalsmith
    );
    assert!(settings.default_hifigan_mel_stretch);
    assert!(settings.sync_edits_across_takes);
    assert!(settings.split_transition_enabled);
    assert_eq!(settings.split_transition_mode, "overlap");
    assert_eq!(settings.split_transition_duration_unit, "seconds");
    assert!((settings.split_transition_duration_sec - 0.01).abs() < 1e-12);
    assert!((settings.split_transition_duration_percent - 1.0).abs() < 1e-12);
    assert_eq!(settings.split_transition_curve, "keep");
    assert_eq!(settings.split_transition_overlap_crossfade, "auto");
}

#[test]
fn ui_settings_normalizes_split_transition_values() {
    let mut settings = UiSettings {
        split_transition_mode: "bogus".to_string(),
        split_transition_duration_unit: "frames".to_string(),
        split_transition_duration_sec: 9999.0,
        split_transition_duration_percent: 999.0,
        split_transition_curve: "nope".to_string(),
        split_transition_overlap_crossfade: "sometimes".to_string(),
        ..UiSettings::default()
    };
    settings.normalize_split_transition();
    assert_eq!(settings.split_transition_mode, "overlap");
    assert_eq!(settings.split_transition_duration_unit, "seconds");
    assert!((settings.split_transition_duration_sec - 10.0).abs() < 1e-12);
    assert!((settings.split_transition_duration_percent - 100.0).abs() < 1e-12);
    assert_eq!(settings.split_transition_curve, "keep");
    assert_eq!(settings.split_transition_overlap_crossfade, "auto");
}

#[test]
fn ui_settings_migrates_legacy_split_transition_curve_names() {
    // Old named curves (before the fade model refactor) -> new preset ids; unknown => "keep".
    let migrate = |curve: &str| {
        let mut settings = UiSettings {
            split_transition_curve: curve.to_string(),
            ..UiSettings::default()
        };
        settings.normalize_split_transition();
        settings.split_transition_curve
    };
    assert_eq!(migrate("keep"), "keep");
    assert_eq!(migrate("linear"), "linear");
    assert_eq!(migrate("lateSharp"), "lateSharp");
    assert_eq!(migrate("sine"), "sSlight");
    assert_eq!(migrate("scurve"), "sSlight");
    assert_eq!(migrate("exponential"), "lateSlight");
    assert_eq!(migrate("logarithmic"), "convexSlight");
    assert_eq!(migrate("bogus"), "keep");
}

/// A dirty placement value must go back to "absent" (`None`), not be rewritten to the default:
/// `None` makes the frontend migrate the old boolean, while `"auto"` would move an old user's
/// readout to the status bar.
#[test]
fn ui_settings_rejects_an_unknown_playhead_time_placement() {
    let legacy: UiSettings = serde_json::from_value(serde_json::json!({ "autoCrossfade": true }))
        .expect("旧配置必须能读");
    assert_eq!(
        legacy.playhead_time_placement, None,
        "缺字段必须读成 None（= 交给前端按旧布尔迁移）"
    );

    let mut bogus = UiSettings {
        playhead_time_placement: Some("somewhere".to_string()),
        ..UiSettings::default()
    };
    bogus.normalize_split_transition();
    assert_eq!(bogus.playhead_time_placement, None, "非法值必须置 None");

    for valid in ["auto", "toolbar", "statusBar", "trackHeader", "hidden"] {
        let mut settings = UiSettings {
            playhead_time_placement: Some(valid.to_string()),
            ..UiSettings::default()
        };
        settings.normalize_split_transition();
        assert_eq!(settings.playhead_time_placement.as_deref(), Some(valid));
    }
}

#[test]
fn ui_settings_normalizes_auto_scroll_mode() {
    let settings = UiSettings::default();
    assert_eq!(settings.auto_scroll_mode, "scroll");

    let mut bogus = UiSettings {
        auto_scroll_mode: "teleport".to_string(),
        ..UiSettings::default()
    };
    bogus.normalize_auto_scroll_mode();
    assert_eq!(bogus.auto_scroll_mode, "scroll");

    let mut page = UiSettings {
        auto_scroll_mode: "page".to_string(),
        ..UiSettings::default()
    };
    page.normalize_auto_scroll_mode();
    assert_eq!(page.auto_scroll_mode, "page");
}

/// An old config (no autoScrollMode) must load; a new value must write back unchanged.
#[test]
fn auto_scroll_mode_round_trips_and_tolerates_missing() {
    let legacy: UiSettings =
        serde_json::from_value(serde_json::json!({ "autoScroll": true })).expect("旧配置必须能读");
    assert_eq!(legacy.auto_scroll_mode, "scroll");
    assert!(legacy.auto_scroll);

    let page: UiSettings = serde_json::from_value(serde_json::json!({ "autoScrollMode": "page" }))
        .expect("新字段必须能读");
    assert_eq!(page.auto_scroll_mode, "page");

    let encoded = serde_json::to_value(&page).expect("serialize");
    assert_eq!(encoded["autoScrollMode"], serde_json::json!("page"));
}

#[test]
fn ui_settings_normalizes_ripple_mode() {
    let settings = UiSettings::default();
    assert_eq!(settings.ripple_enabled, Some(false));
    assert_eq!(settings.ripple_mode, "track");

    // Unknown direction: direction back to default, switch off (a broken config must not turn
    // ripple on).
    let mut bogus = UiSettings {
        ripple_mode: "sideways".to_string(),
        ripple_enabled: Some(true),
        ..UiSettings::default()
    };
    bogus.normalize_ripple_mode();
    assert_eq!(bogus.ripple_enabled, Some(false));
    assert_eq!(bogus.ripple_mode, "track");

    let mut all_mode = UiSettings {
        ripple_mode: "all".to_string(),
        ripple_enabled: Some(true),
        ..UiSettings::default()
    };
    all_mode.normalize_ripple_mode();
    assert_eq!(all_mode.ripple_enabled, Some(true));
    assert_eq!(all_mode.ripple_mode, "all");
}

/// An old config (one three-valued `rippleMode`) must migrate to "switch + direction" and must
/// NOT read the user's "on" as "off".
#[test]
fn legacy_ripple_mode_migrates_to_enabled_plus_scope() {
    let migrate = |value: &str| {
        let mut settings: UiSettings =
            serde_json::from_value(serde_json::json!({ "rippleMode": value }))
                .expect("旧配置必须能读");
        assert!(
            settings.ripple_enabled.is_none(),
            "旧配置里不该有 rippleEnabled"
        );
        settings.normalize_ripple_mode();
        (settings.ripple_enabled, settings.ripple_mode)
    };
    assert_eq!(migrate("off"), (Some(false), "track".to_string()));
    assert_eq!(migrate("track"), (Some(true), "track".to_string()));
    assert_eq!(migrate("all"), (Some(true), "all".to_string()));
    assert_eq!(migrate("sideways"), (Some(false), "track".to_string()));
}

/// A new config remembers the direction even when off (re-enabling after restart must not
/// reset it to "by track").
#[test]
fn new_ripple_settings_keep_scope_while_disabled() {
    let mut settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "rippleEnabled": false, "rippleMode": "all" }))
            .expect("新配置必须能读");
    settings.normalize_ripple_mode();
    assert_eq!(settings.ripple_enabled, Some(false));
    assert_eq!(settings.ripple_mode, "all");

    let encoded = serde_json::to_value(&settings).expect("serialize");
    assert_eq!(encoded["rippleEnabled"], serde_json::json!(false));
    assert_eq!(encoded["rippleMode"], serde_json::json!("all"));
}

// ── Window state: sanitize / merge / monitor intersection check ──────────

use super::{
    centered_position, clamp_size_to_bounds, load_window_state, merge_window_state, overlap_size,
    sanitize_window_state, save_window_state, PhysicalRect, WindowState, MIN_VISIBLE_OVERLAP_H,
    MIN_VISIBLE_OVERLAP_W,
};

#[test]
fn sanitize_window_state_rejects_degenerate_sizes() {
    let ws = WindowState {
        x: Some(100),
        y: Some(100),
        width: Some(0.0),
        height: Some(-5.0),
        maximized: Some(false),
        fullscreen: Some(false),
    };
    let clean = sanitize_window_state(ws);
    assert_eq!(clean.width, None);
    assert_eq!(clean.height, None);
    assert_eq!(clean.x, Some(100));
    assert_eq!(clean.y, Some(100));

    let bad = WindowState {
        width: Some(f64::NAN),
        height: Some(100_000_000.0),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(bad);
    assert_eq!(clean.width, None);
    assert_eq!(clean.height, None);

    let ok = WindowState {
        width: Some(1280.0),
        height: Some(800.0),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(ok);
    assert_eq!(clean.width, Some(1280.0));
    assert_eq!(clean.height, Some(800.0));
}

#[test]
fn sanitize_window_state_coordinate_rules() {
    // -25600 is a legal coordinate on multi-monitor layouts (left secondary screen) and must not
    // be killed by a threshold; the restore side checks monitor intersection.
    let ws = WindowState {
        x: Some(-25600),
        y: Some(-25600),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(ws);
    assert_eq!(clean.x, Some(-25600));
    assert_eq!(clean.y, Some(-25600));

    // The Windows minimized-parking sentinel (physical -32000, still <= -32000 after
    // low-scale conversion) and out-of-range coordinates must be rejected.
    let ws = WindowState {
        x: Some(-32000),
        y: Some(-32000),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(ws);
    assert_eq!(clean.x, None);
    assert_eq!(clean.y, None);

    let ws = WindowState {
        x: Some(5_000_000),
        y: Some(-5_000_000),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(ws);
    assert_eq!(clean.x, None);
    assert_eq!(clean.y, None);
}

#[test]
fn merge_window_state_keeps_last_good_geometry_when_capture_unavailable() {
    // Geometry cannot be captured while minimized / maximized / fullscreen / hidden (all None):
    // keep the last good value.
    let prev = WindowState {
        x: Some(100),
        y: Some(200),
        width: Some(1280.0),
        height: Some(800.0),
        maximized: Some(false),
        fullscreen: Some(false),
    };
    let incoming = WindowState {
        maximized: Some(true),
        ..WindowState::default()
    };
    let merged = merge_window_state(prev, incoming);
    assert_eq!(merged.x, Some(100));
    assert_eq!(merged.y, Some(200));
    assert_eq!(merged.width, Some(1280.0));
    assert_eq!(merged.height, Some(800.0));
    assert_eq!(merged.maximized, Some(true));
}

#[test]
fn merge_window_state_self_heals_poisoned_geometry() {
    let prev = WindowState {
        x: Some(-25600),
        y: Some(-25600),
        width: Some(0.0),
        height: Some(0.0),
        maximized: Some(false),
        fullscreen: Some(false),
    };
    let incoming = WindowState {
        maximized: Some(false),
        ..WindowState::default()
    };
    let merged = merge_window_state(prev, incoming);
    assert_eq!(merged.width, None);
    assert_eq!(merged.height, None);
    assert_eq!(merged.x, Some(-25600));
    assert_eq!(merged.y, Some(-25600));
}

#[test]
fn overlap_and_fallback_geometry_helpers() {
    let monitor = PhysicalRect {
        x: 0.0,
        y: 0.0,
        width: 1920.0,
        height: 1080.0,
    };
    let parked = PhysicalRect {
        x: -32000.0,
        y: -32000.0,
        width: 1280.0,
        height: 800.0,
    };
    assert_eq!(overlap_size(&parked, &monitor), (0.0, 0.0));

    let barely = PhysicalRect {
        x: monitor.width - 100.0,
        y: 0.0,
        width: 1280.0,
        height: 800.0,
    };
    let (ow, oh) = overlap_size(&barely, &monitor);
    assert_eq!((ow, oh), (100.0, 800.0));
    assert!(ow < MIN_VISIBLE_OVERLAP_W || oh < MIN_VISIBLE_OVERLAP_H);

    let inside = PhysicalRect {
        x: 10.0,
        y: 10.0,
        width: 800.0,
        height: 600.0,
    };
    assert_eq!(overlap_size(&inside, &monitor), (800.0, 600.0));

    assert_eq!(
        clamp_size_to_bounds(4000.0, 3000.0, &monitor),
        (1920.0, 1080.0)
    );
    assert_eq!(centered_position((800.0, 600.0), &monitor), (560, 240));
    assert_eq!(centered_position((3840.0, 2160.0), &monitor), (0, 0));
}

/// The file lock must really exclude: while one holder keeps it, another handle (even a second
/// fd in the same process, since flock/LockFileEx count per open description) cannot take it.
/// A testable stand-in for "two processes do not interleave their read-modify-write".
#[test]
fn config_file_lock_is_actually_exclusive() {
    let dir = std::env::temp_dir().join(format!(
        "hifishifter_cfg_lock_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("create temp config dir");

    let held = acquire_config_file_lock(&dir).expect("first acquire");
    let second = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("app_config.json.lock"))
        .expect("second open");
    assert!(
        second.try_lock().is_err(),
        "second handle must not acquire while the first is held"
    );
    drop(held);
    let reacquired = acquire_config_file_lock(&dir).expect("re-acquire after release");
    drop(reacquired);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn save_window_state_round_trip_merges_and_self_heals() {
    let dir = std::env::temp_dir().join(format!(
        "hifishifter_cfg_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("create temp config dir");

    save_window_state(
        &dir,
        &WindowState {
            x: Some(120),
            y: Some(48),
            width: Some(1440.0),
            height: Some(900.0),
            maximized: Some(false),
            fullscreen: Some(false),
        },
    );
    let ws = load_window_state(&dir);
    assert_eq!(ws.x, Some(120));
    assert_eq!(ws.y, Some(48));
    assert_eq!(ws.width, Some(1440.0));
    assert_eq!(ws.height, Some(900.0));

    let poisoned = r#"{"window":{"x":-25600,"y":-25600,"width":0.0,"height":0.0,"maximized":false,"fullscreen":false}}"#;
    std::fs::write(dir.join("app_config.json"), poisoned).expect("write poisoned config");

    // Minimized: geometry not captured (all None) -> merge keeps the polluted geometry ->
    // the size is sanitized.
    save_window_state(
        &dir,
        &WindowState {
            maximized: Some(true),
            ..WindowState::default()
        },
    );
    let ws = load_window_state(&dir);
    assert_eq!(ws.width, None);
    assert_eq!(ws.height, None);
    assert_eq!(ws.x, Some(-25600));
    assert_eq!(ws.y, Some(-25600));
    assert_eq!(ws.maximized, Some(true));

    save_window_state(
        &dir,
        &WindowState {
            x: Some(10),
            y: Some(20),
            width: Some(1280.0),
            height: Some(720.0),
            maximized: Some(false),
            fullscreen: Some(false),
        },
    );
    let ws = load_window_state(&dir);
    assert_eq!((ws.x, ws.y), (Some(10), Some(20)));
    assert_eq!((ws.width, ws.height), (Some(1280.0), Some(720.0)));

    let _ = std::fs::remove_dir_all(&dir);
}

// ── Frontend preferences ─────────────────────────────────────────────

/// Each test uses its own temporary directory: these functions really write to disk.
fn prefs_scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("hfs-prefs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// Concurrent read-modify-write must not lose updates. Every `save_*` reads the whole config,
/// changes one field and writes it back; without serialization the later write overwrites the
/// earlier. Two threads write **different** keys, so a broken lock almost surely loses one.
#[test]
fn concurrent_preference_writes_do_not_lose_updates() {
    let dir = prefs_scratch("concurrent");
    std::thread::scope(|scope| {
        let a = dir.clone();
        scope.spawn(move || {
            for _ in 0..200 {
                let mut patch = std::collections::BTreeMap::new();
                patch.insert("hifishifter.a".to_string(), "1".to_string());
                super::save_frontend_prefs(&a, &patch);
            }
        });
        let b = dir.clone();
        scope.spawn(move || {
            for _ in 0..200 {
                let mut patch = std::collections::BTreeMap::new();
                patch.insert("hifishifter.b".to_string(), "2".to_string());
                super::save_frontend_prefs(&b, &patch);
            }
        });
    });
    let prefs = super::load_frontend_prefs(&dir);
    assert_eq!(prefs.get("hifishifter.a").map(String::as_str), Some("1"));
    assert_eq!(prefs.get("hifishifter.b").map(String::as_str), Some("2"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Written frontend preferences must read back unchanged (the minimal "settings persist"
/// contract).
#[test]
fn frontend_prefs_round_trip() {
    let dir = prefs_scratch("round-trip");
    let mut patch = std::collections::BTreeMap::new();
    patch.insert("hifishifter.locale".to_string(), "ja-JP".to_string());
    patch.insert(
        "hifishifter.keybindings".to_string(),
        "{\"a\":1}".to_string(),
    );

    let saved = super::save_frontend_prefs(&dir, &patch);
    assert_eq!(
        saved.get("hifishifter.locale").map(String::as_str),
        Some("ja-JP")
    );

    let loaded = super::load_frontend_prefs(&dir);
    assert_eq!(loaded, saved, "重启后前端偏好丢失");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A partial save overwrites only the given keys (the frontend sends only changed items).
#[test]
fn frontend_prefs_patch_keeps_untouched_keys() {
    let dir = prefs_scratch("patch");
    let mut first = std::collections::BTreeMap::new();
    first.insert("hifishifter.locale".to_string(), "ko-KR".to_string());
    first.insert("hifishifter.pxPerSec".to_string(), "120".to_string());
    super::save_frontend_prefs(&dir, &first);

    let mut second = std::collections::BTreeMap::new();
    second.insert("hifishifter.pxPerSec".to_string(), "240".to_string());
    super::save_frontend_prefs(&dir, &second);

    let loaded = super::load_frontend_prefs(&dir);
    assert_eq!(
        loaded.get("hifishifter.pxPerSec").map(String::as_str),
        Some("240")
    );
    assert_eq!(
        loaded.get("hifishifter.locale").map(String::as_str),
        Some("ko-KR"),
        "未参与本次保存的键不得丢失"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A deleted key cannot be read back (the landing point of "reset to default").
#[test]
fn frontend_prefs_delete_removes_only_the_named_keys() {
    let dir = prefs_scratch("delete");
    let mut patch = std::collections::BTreeMap::new();
    patch.insert("hifishifter.appearance".to_string(), "dark".to_string());
    patch.insert("hifishifter.customThemes".to_string(), "[]".to_string());
    super::save_frontend_prefs(&dir, &patch);

    let after = super::delete_frontend_prefs(&dir, &["hifishifter.appearance".to_string()]);
    assert!(!after.contains_key("hifishifter.appearance"));
    assert!(
        after.contains_key("hifishifter.customThemes"),
        "只该删指定的键"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Frontend preferences and UI settings must not interfere: writing one must not reset the
/// other (they share one file; a whole-replace write would reset all UI settings on every zoom
/// change).
#[test]
fn frontend_prefs_and_ui_settings_do_not_clobber_each_other() {
    let dir = prefs_scratch("no-clobber");
    let mut ui = super::load_ui_settings(&dir);
    ui.auto_crossfade = true;
    ui.ruler_label_spacing_px = 123;
    super::save_ui_settings(&dir, &ui);

    let mut patch = std::collections::BTreeMap::new();
    patch.insert("hifishifter.locale".to_string(), "zh-TW".to_string());
    super::save_frontend_prefs(&dir, &patch);

    let ui_after = super::load_ui_settings(&dir);
    assert!(ui_after.auto_crossfade, "写偏好不得重置 UI 设置");
    assert_eq!(ui_after.ruler_label_spacing_px, 123);
    assert_eq!(
        super::load_frontend_prefs(&dir)
            .get("hifishifter.locale")
            .map(String::as_str),
        Some("zh-TW")
    );

    let mut ui2 = super::load_ui_settings(&dir);
    ui2.auto_crossfade = false;
    super::save_ui_settings(&dir, &ui2);
    assert_eq!(
        super::load_frontend_prefs(&dir)
            .get("hifishifter.locale")
            .map(String::as_str),
        Some("zh-TW"),
        "写 UI 设置不得丢掉前端偏好"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Atomic replacement must really overwrite an existing target (`rename` cannot on Windows,
/// and "delete then rename" leaves a window with no target file).
#[test]
fn atomic_replace_overwrites_an_existing_file() {
    let dir = prefs_scratch("atomic");
    let target = dir.join("app_config.json");
    let tmp = dir.join("app_config.json.tmp");
    std::fs::write(&target, b"old").unwrap();
    std::fs::write(&tmp, b"new").unwrap();

    super::replace_file_atomically(&tmp, &target).expect("replace must succeed");
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
    assert!(!tmp.exists(), "临时文件应已被改名消耗掉");

    let _ = std::fs::remove_dir_all(&dir);
}
