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

/// The factory default is "no duration lower bound".
#[test]
fn factory_default_has_no_duration_floor() {
    let s = super::RenderCacheSettings::default();
    assert_eq!(s.min_clip_secs, 0.0);
    assert_eq!(s.min_entry_kb, 4);
    assert_eq!(s.min_entry_bytes(), 4 * 1024);
}
