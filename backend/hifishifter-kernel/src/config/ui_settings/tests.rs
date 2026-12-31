use super::UiSettings;
use crate::time_stretch::UserStretchAlgorithm;

/// Old and new configs must both deserialize with a `dockPlugin` key (old files lack it).
#[test]
fn a_config_without_the_plugin_layout_still_loads() {
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "autoCrossfade": false }))
            .expect("旧配置必须能读");
    assert!(settings.dock_plugin.is_null());
}

/// Unvoiced-frame fill policy: default `bridge`, lenient parsing, `get` reflects `set` at once.
#[test]
fn unvoiced_pitch_policy_defaults_and_parses_loosely() {
    let _guard = crate::config::channel_policy_test_guard();
    let original = crate::config::unvoiced_pitch_policy();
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
        crate::config::set_unvoiced_pitch_policy(text);
        assert_eq!(
            crate::config::unvoiced_pitch_policy(),
            expected,
            "配置值 {text:?} 解析错"
        );
    }
    crate::config::set_unvoiced_pitch_policy(original.as_name());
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
fn ui_settings_defaults_to_signalsmith_and_hifigan_mel_stretch_on() {
    let settings = UiSettings::default();
    assert_eq!(
        settings.default_stretch_algorithm,
        UserStretchAlgorithm::Signalsmith
    );
    assert!(settings.default_hifigan_mel_stretch);
    assert!(settings.sync_edits_across_takes);
    assert!(settings.split_transition_enabled);
    assert_eq!(settings.split_transition_mode, "fade");
    assert_eq!(settings.split_transition_duration_unit, "seconds");
    assert!((settings.split_transition_duration_sec - 0.01).abs() < 1e-12);
    assert!((settings.split_transition_duration_percent - 1.0).abs() < 1e-12);
    assert_eq!(settings.split_transition_curve, "keep");
    assert_eq!(settings.split_transition_overlap_crossfade, "auto");
}

#[test]
fn pitch_midi_export_preferences_default_and_round_trip() {
    let defaults = UiSettings::default();
    assert_eq!(defaults.pitch_midi_export_segmentation_mode, "auto");
    assert!(!defaults.pitch_midi_export_slides_as_pitch_bend);
    assert!(!defaults.pitch_midi_export_move_region_to_start);
    assert!(defaults.pitch_midi_export_output_path.is_none());

    // An old config without these fields gets the defaults.
    let legacy: UiSettings = serde_json::from_value(serde_json::json!({
        "autoCrossfade": true
    }))
    .expect("an old config must load");
    assert_eq!(legacy.pitch_midi_export_segmentation_mode, "auto");
    assert!(!legacy.pitch_midi_export_slides_as_pitch_bend);
    assert!(!legacy.pitch_midi_export_move_region_to_start);
    assert!(legacy.pitch_midi_export_output_path.is_none());

    let parsed: UiSettings = serde_json::from_value(serde_json::json!({
        "pitchMidiExportSegmentationMode": "legacy",
        "pitchMidiExportSlidesAsPitchBend": true,
        "pitchMidiExportMoveRegionToStart": true,
        "pitchMidiExportOutputPath": "  /tmp/take.mid  "
    }))
    .expect("the export preferences must load");
    let mut parsed = parsed;
    parsed.normalize_pitch_midi_export();
    assert_eq!(parsed.pitch_midi_export_segmentation_mode, "legacy");
    assert!(parsed.pitch_midi_export_slides_as_pitch_bend);
    assert!(parsed.pitch_midi_export_move_region_to_start);
    assert_eq!(
        parsed.pitch_midi_export_output_path.as_deref(),
        Some("/tmp/take.mid")
    );

    let encoded = serde_json::to_value(&parsed).expect("serialize");
    assert_eq!(
        encoded["pitchMidiExportSegmentationMode"],
        serde_json::json!("legacy")
    );
    assert_eq!(
        encoded["pitchMidiExportSlidesAsPitchBend"],
        serde_json::json!(true)
    );
    assert_eq!(
        encoded["pitchMidiExportMoveRegionToStart"],
        serde_json::json!(true)
    );
    assert_eq!(
        encoded["pitchMidiExportOutputPath"],
        serde_json::json!("/tmp/take.mid")
    );

    let mut bogus = UiSettings {
        pitch_midi_export_segmentation_mode: "weird".to_string(),
        pitch_midi_export_output_path: Some("   ".to_string()),
        ..UiSettings::default()
    };
    bogus.normalize_pitch_midi_export();
    assert_eq!(bogus.pitch_midi_export_segmentation_mode, "auto");
    assert!(bogus.pitch_midi_export_output_path.is_none());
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
    assert_eq!(settings.split_transition_mode, "fade");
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

#[test]
fn mcp_preferences_default_off_and_round_trip() {
    let ui = UiSettings::default();
    assert!(!ui.mcp.token_enabled);
    assert!(!ui.mcp.plugin_token_enabled);
    assert!(!ui.mcp.start_on_launch);
    assert!(!ui.mcp.permissions.edit_project);
    assert!(!ui.mcp.permissions.control_ui);
    assert!(!ui.mcp.permissions.allow_overwrite);
    assert!(ui.mcp.permissions.file_roots.is_empty());

    let parsed: UiSettings = serde_json::from_value(serde_json::json!({
        "mcp": {
            "tokenEnabled": true,
            "pluginTokenEnabled": true,
            "startOnLaunch": true,
            "permissions": {
                "editProject": true,
                "controlUi": true,
                "allowOverwrite": true,
                "fileRoots": ["C:\\audio"]
            }
        }
    }))
    .expect("MCP preferences must deserialize");
    assert!(parsed.mcp.token_enabled);
    assert!(parsed.mcp.plugin_token_enabled);
    assert!(parsed.mcp.start_on_launch);
    assert!(parsed.mcp.permissions.edit_project);
    assert_eq!(parsed.mcp.permissions.file_roots, vec!["C:\\audio"]);
    let encoded = serde_json::to_value(&parsed).expect("serialize");
    assert_eq!(encoded["mcp"]["tokenEnabled"], serde_json::json!(true));
    assert_eq!(
        encoded["mcp"]["pluginTokenEnabled"],
        serde_json::json!(true)
    );
    assert_eq!(
        encoded["mcp"]["permissions"]["controlUi"],
        serde_json::json!(true)
    );
}
