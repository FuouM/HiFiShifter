use super::*;

// ── 旧工程迁移：气声/张力曲线非默认 ⇒ 自动置位分离开关 ──────────────
//
// 背景：旧版张力是渲染后处理，**开关关闭时也生效**。改版后张力依赖分离，
// 若不迁移，这些工程会静默失去张力效果。详见
// `TimelineState::migrate_legacy_breath_separation`。

/// 张力曲线非默认 + 开关未开 ⇒ 迁移后开关被置位。
#[test]
fn migration_enables_switch_for_non_default_tension() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    {
        let entry = tl.params_by_root_track.entry(root.clone()).or_default();
        entry
            .extra_curves
            .insert("hifigan_tension".to_string(), vec![0.0, 80.0, 0.0]);
    }

    tl.migrate_legacy_breath_separation(5);

    let on = tl
        .params_by_root_track
        .get(&root)
        .map(|e| crate::pitch_editing::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(
        on,
        "a non-default tension curve must enable separation on migration"
    );
}

/// 气声曲线非默认 + 开关未开 ⇒ 同样置位。
#[test]
fn migration_enables_switch_for_non_default_breath_gain() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    {
        let entry = tl.params_by_root_track.entry(root.clone()).or_default();
        // breath_gain 默认 1.0，0.5 表示用户真的调过
        entry
            .extra_curves
            .insert("breath_gain".to_string(), vec![1.0, 0.5, 1.0]);
    }

    tl.migrate_legacy_breath_separation(5);

    let on = tl
        .params_by_root_track
        .get(&root)
        .map(|e| crate::pitch_editing::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(
        on,
        "a non-default breath gain curve must enable separation on migration"
    );
}

/// 曲线**存在但全为默认值** ⇒ **不得**置位。
///
/// 这是"无端触发一次 HNSEP 分离"的防线：空曲线与全默认曲线语义等价，
/// 按存在性判断会让仅被物化过的曲线也打开开关，用户会莫名经历一次慢渲染。
#[test]
fn migration_ignores_curves_that_are_all_default() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    {
        let entry = tl.params_by_root_track.entry(root.clone()).or_default();
        entry
            .extra_curves
            .insert("hifigan_tension".to_string(), vec![0.0, 0.0, 0.0]);
        entry
            .extra_curves
            .insert("breath_gain".to_string(), vec![1.0, 1.0, 1.0]);
    }

    tl.migrate_legacy_breath_separation(5);

    let on = tl
        .params_by_root_track
        .get(&root)
        .map(|e| crate::pitch_editing::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(
        !on,
        "curves that exist but hold only default values must not enable separation"
    );
}

/// 完全没有曲线 ⇒ 不置位（绝大多数工程的路径，须完全无感知）。
#[test]
fn migration_is_a_noop_without_curves() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    tl.migrate_legacy_breath_separation(5);
    let on = tl
        .params_by_root_track
        .get(&root)
        .map(|e| crate::pitch_editing::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(!on, "a project with no curves must be untouched");
}

/// 开关**已开启**时迁移不得改动它（尊重用户选择，且结果幂等）。
#[test]
fn migration_keeps_an_already_enabled_switch() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    {
        let entry = tl.params_by_root_track.entry(root.clone()).or_default();
        entry.extra_params.insert("breath_enabled".to_string(), 1.0);
    }

    tl.migrate_legacy_breath_separation(5);
    tl.migrate_legacy_breath_separation(5); // 幂等

    assert_eq!(
        tl.params_by_root_track
            .get(&root)
            .and_then(|e| e.extra_params.get("breath_enabled"))
            .copied(),
        Some(1.0)
    );
}

/// clip 级覆盖里有非默认张力曲线 ⇒ 其所属 root track 也要置位。
///
/// 覆盖必须被考虑到：clip 可自带曲线并绕过轨道级设置，
/// 只看轨道级会漏掉这类工程。
#[test]
fn migration_considers_clip_level_overrides() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(Some(root.clone()), None, None, None, None);
    {
        let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        clip.extra_curves = Some(
            [("hifigan_tension".to_string(), vec![0.0, 60.0])]
                .into_iter()
                .collect(),
        );
    }

    tl.migrate_legacy_breath_separation(5);

    let on = tl
        .params_by_root_track
        .get(&root)
        .map(|e| crate::pitch_editing::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(
        on,
        "a clip-level non-default tension curve must enable separation"
    );
}

/// 非有限值（NaN/Inf）不算"非默认" —— 否则损坏的数据会无端打开开关。
#[test]
fn migration_ignores_non_finite_values() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    {
        let entry = tl.params_by_root_track.entry(root.clone()).or_default();
        entry.extra_curves.insert(
            "hifigan_tension".to_string(),
            vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY],
        );
    }

    tl.migrate_legacy_breath_separation(5);

    let on = tl
        .params_by_root_track
        .get(&root)
        .map(|e| crate::pitch_editing::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(!on, "NaN/Inf must not count as a user edit");
}

/// v6 工程里用户手动**关掉**的开关，必须在再次打开工程时保持关闭。
///
/// 【为什么单独钉住】迁移的本意是"打开旧工程的开关"，一旦它变成
/// "保证开关是打开的"，用户关掉开关的选择就会在每次打开工程时被静默
/// 撤销：张力重新出现、音频变化、还要白跑一次 HNSEP。曾因缺少版本门控
/// 而真实存在此 bug。
#[test]
fn v6_project_keeps_user_disabled_separation_switch() {
    let mut tl = TimelineState::default();
    let track = tl.tracks[0].id.clone();
    // 非默认张力曲线（迁移的触发条件）
    tl.params_by_root_track
        .entry(track.clone())
        .or_default()
        .extra_curves
        .insert("hifigan_tension".to_string(), vec![0.0, 0.0, 0.6, 0.0]);
    // 用户显式关闭
    tl.params_by_root_track
        .get_mut(&track)
        .unwrap()
        .extra_params
        .insert("breath_enabled".to_string(), 0.0);

    // 以 v6 打开：不得改写
    tl.migrate_legacy_breath_separation(6);
    let v = tl
        .params_by_root_track
        .get(&track)
        .and_then(|e| e.extra_params.get("breath_enabled"))
        .copied();
    assert_eq!(
        v,
        Some(0.0),
        "v6 project must keep the user's explicit OFF choice"
    );

    // 反复打开也不得漂移
    tl.migrate_legacy_breath_separation(6);
    tl.migrate_legacy_breath_separation(6);
    let v2 = tl
        .params_by_root_track
        .get(&track)
        .and_then(|e| e.extra_params.get("breath_enabled"))
        .copied();
    assert_eq!(v2, Some(0.0), "reopening a v6 project must stay OFF");
}

/// 旧工程（< v6）仍要被迁移打开，且只在此后的版本里不再重复。
#[test]
fn legacy_project_is_migrated_once_then_respects_user() {
    let mut tl = TimelineState::default();
    let track = tl.tracks[0].id.clone();
    tl.params_by_root_track
        .entry(track.clone())
        .or_default()
        .extra_curves
        .insert("hifigan_tension".to_string(), vec![0.0, 0.5, 0.0]);

    // v5 打开 ⇒ 迁移置位
    tl.migrate_legacy_breath_separation(5);
    assert_eq!(
        tl.params_by_root_track
            .get(&track)
            .and_then(|e| e.extra_params.get("breath_enabled"))
            .copied(),
        Some(1.0),
        "legacy v5 project with edited tension must be migrated ON"
    );

    // 用户随后关掉并保存为 v6 ⇒ 再次打开不得改回
    tl.params_by_root_track
        .get_mut(&track)
        .unwrap()
        .extra_params
        .insert("breath_enabled".to_string(), 0.0);
    tl.migrate_legacy_breath_separation(6);
    assert_eq!(
        tl.params_by_root_track
            .get(&track)
            .and_then(|e| e.extra_params.get("breath_enabled"))
            .copied(),
        Some(0.0),
        "after the one-shot migration, the user's choice must stick"
    );
}

/// 阈值需与 `TENSION_ACTIVE_EPSILON`（1e-3）同源：肉眼不可见、按全 codebase
/// 口径都算"未编辑"的极小值**不得**触发迁移（否则白跑一次 HNSEP）。
#[test]
fn migration_ignores_sub_threshold_curve_noise() {
    let mut tl = TimelineState::default();
    let track = tl.tracks[0].id.clone();
    tl.params_by_root_track
        .entry(track.clone())
        .or_default()
        .extra_curves
        .insert("hifigan_tension".to_string(), vec![0.0, 1.0e-6, 0.0]);
    tl.migrate_legacy_breath_separation(5);
    assert!(
        tl.params_by_root_track
            .get(&track)
            .and_then(|e| e.extra_params.get("breath_enabled"))
            .is_none(),
        "a curve below TENSION_ACTIVE_EPSILON must not be treated as edited"
    );
}
