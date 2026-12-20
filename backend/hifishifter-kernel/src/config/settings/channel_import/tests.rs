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
