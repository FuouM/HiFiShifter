use super::{acquire_config_file_lock, UiSettings};
use crate::time_stretch::UserStretchAlgorithm;

/// **前端 23 个 MIDI 字段必须原样往返。**
///
/// 【为什么钉这一条】这一层是透传存储；字段表两侧不一致时，用户的表现是
/// "行栈重启就没了"，而没有任何一处日志会说这件事（计划 §0.5：24 个字段里
/// 有 15 个曾经在每一次保存时被静默丢弃）。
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

/// 前端**明天**加的字段也不能丢（`extra` 兜底）。
///
/// 【为什么这一条比上一条更重要】上一条钉的是"这一次补齐了"；这一条钉的是
/// "下一次加字段不会重演"。没有它，本轮的修复只是把同一个缺陷推迟一轮。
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

/// 没有写过的 `lanes` / `snapTargets` 不许凭空长出一个值。
///
/// 【为什么是"缺席"而不是"默认值"】后端不认识行栈的内部形状，也就没有资格替
/// 用户决定"默认是哪几条行"。它写一个空数组回来，前端会把它读成"用户把行栈
/// 清空了"—— 一条没人做过的决定。
#[test]
fn absent_midi_shapes_stay_absent() {
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "midiEditor": { "grid": "1/8" } }))
            .expect("配置必须能读");
    let back = serde_json::to_value(&settings).expect("配置必须能写");
    assert!(back["midiEditor"].get("lanes").is_none());
    assert!(back["midiEditor"].get("snapTargets").is_none());
    assert_eq!(back["midiEditor"]["grid"], serde_json::json!("1/8"));
    // 而缺席的布尔 / 数字字段按默认值补齐（它们与前端出厂值一致）。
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

/// REAPER 导入的 MIDI 默认**作为音高来源**；旧字符串设置单向迁移。
///
/// 【为什么要钉死默认值】它决定"打开一个旧 .rpp"看到的是音高参考线还是
/// 一段普通 MIDI 内容；默认值一变，所有既有工程的打开效果都会跟着变。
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

    // 旧设置：`"midi_take"` ⇒ 不设来源。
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

    // 旧设置：`"pitch_reference"` / 手改坏的值 ⇒ 是来源（默认值优先）。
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

    // 迁移是单向的：落盘不再写旧键。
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

/// 新旧配置都必须能反序列化出 `dockPlugin` 键（旧文件里没有它）。
#[test]
fn a_config_without_the_plugin_layout_still_loads() {
    let settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "autoCrossfade": false }))
            .expect("旧配置必须能读");
    assert!(settings.dock_plugin.is_null());
}

/// 旧配置（出厂时长下限 0.5 s 被序列化进文件、没有 policyVersion）必须被迁移。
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

/// 用户刻意设过的其他时长值不受迁移影响。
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

/// 迁移幂等：版本号已推进后不再改动任何值。
///
/// 这是"用户日后显式把时长设回 0.5"能存活的前提 —— 保存会带上版本号，
/// 因此后续加载不会再把它清掉。
#[test]
fn migration_is_idempotent_and_respects_later_choices() {
    let mut s = super::RenderCacheSettings {
        min_clip_secs: 0.5,
        policy_version: 0,
        ..Default::default()
    };
    s.migrate_admission_policy();
    assert_eq!(s.min_clip_secs, 0.0);

    // 用户显式设回 0.5 并保存（版本号随之落盘）。
    s.min_clip_secs = 0.5;
    s.migrate_admission_policy();
    assert_eq!(s.min_clip_secs, 0.5, "已迁移过的配置不得再次被重置");
}

/// 存量配置里写着旧出厂容差（0.1%）时抬到新默认（1%）。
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

/// 用户刻意设过的其他容差不受迁移影响。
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

/// 迁移幂等：版本号推进后不再改动，用户显式设回 0.1% 也能存活。
#[test]
fn tolerance_migration_is_idempotent_and_respects_later_choices() {
    let mut p = super::ChannelImportPolicy {
        tolerance: super::LEGACY_DEFAULT_TOLERANCE,
        tolerance_version: 0,
        ..Default::default()
    };
    p.migrate_tolerance();
    assert_eq!(p.tolerance, crate::stereo_detect::DEFAULT_TOLERANCE);

    // 用户显式设回 0.1% 并保存（版本号随之落盘）。
    p.tolerance = super::LEGACY_DEFAULT_TOLERANCE;
    p.migrate_tolerance();
    assert_eq!(
        p.tolerance,
        super::LEGACY_DEFAULT_TOLERANCE,
        "已迁移过的配置不得再次被改写"
    );
}

/// 迁移标记必须原样穿过 `normalized()`，否则每次读写都会把它抹掉，
/// 让"用户显式设回旧值"在下次加载时又被重置。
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

/// 存量 app_config.json（无迁移标记）在读取边界被抬到新默认值。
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
    // `migrated` 是私有的读取边界钩子，这里直接调策略层的迁移（同一副作用）。
    cfg.ui.channel_import_policy.migrate_tolerance();
    assert_eq!(
        cfg.ui.channel_import_policy.tolerance,
        crate::stereo_detect::DEFAULT_TOLERANCE,
        "旧配置里的 0.001 必须被抬到 1%"
    );
}

/// 出厂默认本身就是"不设时长下限"。
#[test]
fn factory_default_has_no_duration_floor() {
    let s = super::RenderCacheSettings::default();
    assert_eq!(s.min_clip_secs, 0.0);
    assert_eq!(s.min_entry_kb, 4);
    assert_eq!(s.min_entry_bytes(), 4 * 1024);
}

/// 端到端迁移：真实旧配置文件（`minClipSecs: 0.5`、无 `policyVersion`、
/// 无 `minEntryKb`）经 serde 默认值 + 读取边界迁移后，必须落到
/// "不设时长下限、字节下限 4 KB"。
///
/// 这条测试覆盖的是**反序列化路径**，而不是手工构造的结构体 —— 迁移逻辑
/// 之所以放在 `load_config`，正是因为 serde 默认值与迁移必须协同工作，
/// 只测结构体测不出这一层。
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
    // 回归：显式命令（右键"扫描假立体声并转换"）曾经直接套用导入策略的
    // mode —— `off` 让它静默变成空操作，`alwaysMono` 让它无差别折叠
    // 真立体声。两者都与"扫描假立体声"这个命令名不符。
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
        // 用户的偏好参数原样保留：只换判定语义，不动窗口/容差/目标模式。
        assert_eq!(scan.mono_target_mode, 3, "{mode}: 目标模式必须保留");
        assert_eq!(scan.tolerance, 1e-2, "{mode}: 容差必须保留");
    }
}

/// 未识别帧填充策略：缺省 `bridge`、宽松解析、`set` 之后 `get` 立刻反映。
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
        // 手改配置写错一个字母不该让整份设置加载失败，也不该静默换到别的档。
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

/// 旧配置（没有这个键）必须落到 `bridge`，而不是空串或 `zero`。
///
/// 【为什么这条比看起来重要】`zero` 是"今天的行为"，把它当缺省会让升级后的
/// 用户一个字节的变化都看不到 —— 功能等于没上线；而空串会让 `from_name` 之外
/// 的所有读取点拿到一个不存在的档位。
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
    // 还原，避免影响同进程其它测试。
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
    // 前端总是发全量，但旧配置里没有这一项 —— 缺省必须补成默认值而不是报错
    // （报错会让整份 UiSettings 回退成默认，用户的其他设置一起被清掉）。
    let settings: UiSettings = serde_json::from_value(serde_json::json!({
        "search": { "mode": "fuzzy", "koreanChoseong": false }
    }))
    .expect("partial search settings must deserialize");
    assert_eq!(settings.search.mode, "fuzzy");
    assert!(!settings.search.korean_choseong);
    // 未发送的子键取默认。
    assert!(settings.search.translit);
    assert!(settings.search.heteronym);

    // 回写后仍能读回（`save_ui_settings` 是读-改-写整个结构）。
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
    // 旧命名曲线（淡化模型重构前）→ 新版预设 id；未知值回退 "keep"。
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

/// **放置策略的脏值必须回到"没有这一项"，而不是被改写成默认值。**
///
/// 【为什么这条重要】`None` 是"旧配置"，前端据此按旧布尔迁移（轨道头 / 自动）；
/// 把非法值改写成 `"auto"` 会让一份手改坏的配置把老用户的读数从轨道头悄悄挪到
/// 状态栏 —— 脏数据不该改变用户的既有选择。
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

/// 旧配置（没有 autoScrollMode）必须能读；新值必须能原样回写。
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

    // 未知方向：方向回默认，开关落到关（手改坏的配置不该让波纹编辑意外开启）。
    let mut bogus = UiSettings {
        ripple_mode: "sideways".to_string(),
        ripple_enabled: Some(true),
        ..UiSettings::default()
    };
    bogus.normalize_ripple_mode();
    assert_eq!(bogus.ripple_enabled, Some(false));
    assert_eq!(bogus.ripple_mode, "track");

    // 合法方向原样保留，开关照旧。
    let mut all_mode = UiSettings {
        ripple_mode: "all".to_string(),
        ripple_enabled: Some(true),
        ..UiSettings::default()
    };
    all_mode.normalize_ripple_mode();
    assert_eq!(all_mode.ripple_enabled, Some(true));
    assert_eq!(all_mode.ripple_mode, "all");
}

/// 旧配置（只有一个三值 `rippleMode`）必须被迁移成"开关 + 方向"，
/// 且**不能**把用户的"开着"读成"关着"。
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
    // 手改坏的值：关掉，方向回默认。
    assert_eq!(migrate("sideways"), (Some(false), "track".to_string()));
}

/// 新配置：关闭时仍要记住方向（重启后打开开关不该被重置成"按轨道"）。
#[test]
fn new_ripple_settings_keep_scope_while_disabled() {
    let mut settings: UiSettings =
        serde_json::from_value(serde_json::json!({ "rippleEnabled": false, "rippleMode": "all" }))
            .expect("新配置必须能读");
    settings.normalize_ripple_mode();
    assert_eq!(settings.ripple_enabled, Some(false));
    assert_eq!(settings.ripple_mode, "all");

    // 回写时 rippleEnabled 必须是布尔值而不是 null。
    let encoded = serde_json::to_value(&settings).expect("serialize");
    assert_eq!(encoded["rippleEnabled"], serde_json::json!(false));
    assert_eq!(encoded["rippleMode"], serde_json::json!("all"));
}

// ── 窗口状态：清洗 / 合并 / 显示器交集校验 ────────────────────────────────

use super::{
    centered_position, clamp_size_to_bounds, load_window_state, merge_window_state, overlap_size,
    sanitize_window_state, save_window_state, PhysicalRect, WindowState, MIN_VISIBLE_OVERLAP_H,
    MIN_VISIBLE_OVERLAP_W,
};

#[test]
fn sanitize_window_state_rejects_degenerate_sizes() {
    // 历史版本最小化时落盘的 width=0.0 必须被清洗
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
    // 多显示器布局下 -25600 是合法坐标（左侧副屏），不得被阈值误杀 ——
    // 是否在已连接显示器内由恢复侧交集校验负责
    let ws = WindowState {
        x: Some(-25600),
        y: Some(-25600),
        ..WindowState::default()
    };
    let clean = sanitize_window_state(ws);
    assert_eq!(clean.x, Some(-25600));
    assert_eq!(clean.y, Some(-25600));

    // Windows 最小化停泊哨兵（物理 -32000 经低倍缩放换算后仍 ≤ -32000
    // 的原始值）与超界坐标必须拒绝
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
    // 最小化/最大化/全屏/隐藏关闭时几何捕获不到（全 None）→ 保留上一次好值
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
    // 历史污染文件（width=0.0）在下一次保存时被清洗掉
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
    // 坐标在合法值域内保留（屏幕外与否交给恢复侧交集校验）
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
    // 最小化停泊矩形与显示器不相交
    let parked = PhysicalRect {
        x: -32000.0,
        y: -32000.0,
        width: 1280.0,
        height: 800.0,
    };
    assert_eq!(overlap_size(&parked, &monitor), (0.0, 0.0));

    // 部分可见但低于阈值 → 判定屏幕外
    let barely = PhysicalRect {
        x: monitor.width - 100.0,
        y: 0.0,
        width: 1280.0,
        height: 800.0,
    };
    let (ow, oh) = overlap_size(&barely, &monitor);
    assert_eq!((ow, oh), (100.0, 800.0));
    assert!(ow < MIN_VISIBLE_OVERLAP_W || oh < MIN_VISIBLE_OVERLAP_H);

    // 完整在屏内
    let inside = PhysicalRect {
        x: 10.0,
        y: 10.0,
        width: 800.0,
        height: 600.0,
    };
    assert_eq!(overlap_size(&inside, &monitor), (800.0, 600.0));

    // 尺寸钳制与居中回退
    assert_eq!(
        clamp_size_to_bounds(4000.0, 3000.0, &monitor),
        (1920.0, 1080.0)
    );
    assert_eq!(centered_position((800.0, 600.0), &monitor), (560, 240));
    // 窗口大于显示器时贴左上角
    assert_eq!(centered_position((3840.0, 2160.0), &monitor), (0, 0));
}

/// 文件锁必须真正互斥：持有者未释放前，另一把句柄（同进程内开的第二个
/// fd 也一样 —— flock/LockFileEx 都按打开描述计锁）拿不到锁。这是"两个
/// 进程不会插进彼此的读-改-写"的可测替身。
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

    // 正常保存 → 读回一致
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

    // 模拟历史污染文件（0.0 尺寸 / 停泊坐标）直接落盘
    let poisoned = r#"{"window":{"x":-25600,"y":-25600,"width":0.0,"height":0.0,"maximized":false,"fullscreen":false}}"#;
    std::fs::write(dir.join("app_config.json"), poisoned).expect("write poisoned config");

    // 最小化关闭：几何捕获不到（全 None）→ 合并保留污染几何 → 清洗尺寸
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

    // 恢复正常关闭 → 几何被新值覆盖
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

// ── 前端偏好 ────────────────────────────────────────────────────────

/// 每个测试用独立临时目录：这些函数真的落盘，共用目录会让并行测试互相踩。
fn prefs_scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("hfs-prefs-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// 并发的读-改-写不得互相丢更新。
///
/// 【为什么这是回归测试】每个 `save_*` 都是"读整份 → 改一个字段 → 整体写回"。没有
/// 串行化时，两个调用者交错会让后写的那份覆盖先写的改动（Tauri 命令跑在线程池上，
/// 同进程内就能并发）。这里两个线程各写**不同**的键：锁失效时几乎必然丢掉一边。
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

/// 写入的前端偏好必须能原样读回（这就是"设置持久化"的最小契约）。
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

    // 重新读盘（模拟宿主重启）：值必须还在。
    let loaded = super::load_frontend_prefs(&dir);
    assert_eq!(loaded, saved, "重启后前端偏好丢失");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 部分保存只覆盖给出的键 —— 前端一次只发变更项，抹掉其余等于"改一个设置丢一批"。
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

/// 删除键后读不回来（"重置为默认"的落点）。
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

/// 前端偏好与 UI 设置互不干扰：写偏好不能重置 UI 设置，反之亦然。
///
/// 【为什么单独钉这一条】两者共用一个文件。若偏好写走"整体替换"，用户每改一次
/// 缩放就会把整套 UI 设置打回默认 —— 而症状是"设置偶尔丢失"，极难复现。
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

    // 反向：再写一次 UI 设置，偏好必须还在。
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

/// 原子替换必须真的覆盖已存在的目标文件（Windows 上 `rename` 做不到，
/// 而"先删再改名"会留下一个目标文件不存在的窗口）。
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
