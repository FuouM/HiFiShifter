use super::*;

// Legacy migration: non-default breath / tension curves => the separation switch is set.
// Old tension was a render post-process that worked even with the switch off; now it needs
// separation, so unmigrated projects silently lose it. See
// `TimelineState::migrate_legacy_breath_separation`.

/// Non-default tension curve + switch off => the switch is set after migration.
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
        .map(|e| crate::param_defaults::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(
        on,
        "a non-default tension curve must enable separation on migration"
    );
}

/// Non-default breath curve + switch off => also set.
#[test]
fn migration_enables_switch_for_non_default_breath_gain() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    {
        let entry = tl.params_by_root_track.entry(root.clone()).or_default();
        // breath_gain defaults to 1.0; 0.5 means the user really adjusted it
        entry
            .extra_curves
            .insert("breath_gain".to_string(), vec![1.0, 0.5, 1.0]);
    }

    tl.migrate_legacy_breath_separation(5);

    let on = tl
        .params_by_root_track
        .get(&root)
        .map(|e| crate::param_defaults::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(
        on,
        "a non-default breath gain curve must enable separation on migration"
    );
}

/// A curve that **exists but holds only defaults** must **not** set the switch (guard against a
/// needless HNSEP separation: empty and all-default curves are equivalent).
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
        .map(|e| crate::param_defaults::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(
        !on,
        "curves that exist but hold only default values must not enable separation"
    );
}

/// No curves at all => not set (the path of most projects; must be imperceptible).
#[test]
fn migration_is_a_noop_without_curves() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    tl.migrate_legacy_breath_separation(5);
    let on = tl
        .params_by_root_track
        .get(&root)
        .map(|e| crate::param_defaults::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(!on, "a project with no curves must be untouched");
}

/// An **already enabled** switch is left alone by the migration (idempotent).
#[test]
fn migration_keeps_an_already_enabled_switch() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    {
        let entry = tl.params_by_root_track.entry(root.clone()).or_default();
        entry.extra_params.insert("breath_enabled".to_string(), 1.0);
    }

    tl.migrate_legacy_breath_separation(5);
    tl.migrate_legacy_breath_separation(5); // idempotent

    assert_eq!(
        tl.params_by_root_track
            .get(&root)
            .and_then(|e| e.extra_params.get("breath_enabled"))
            .copied(),
        Some(1.0)
    );
}

/// A non-default tension curve in a clip-level override => its root track is set too (a clip can
/// carry its own curves around the track-level setting).
#[test]
fn migration_considers_clip_level_overrides() {
    let mut tl = TimelineState::default();
    let root = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(root.clone()),
        None,
        None,
        None,
        None,
        Default::default(),
    );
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
        .map(|e| crate::param_defaults::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(
        on,
        "a clip-level non-default tension curve must enable separation"
    );
}

/// Non-finite values (NaN/Inf) do not count as "non-default".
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
        .map(|e| crate::param_defaults::extra_param_enabled(&e.extra_params, "breath_enabled"))
        .unwrap_or(false);
    assert!(!on, "NaN/Inf must not count as a user edit");
}

/// A switch the user turned **off** in a v6 project must stay off on reopen. Pinned separately:
/// the migration means "turn on an old project's switch", not "guarantee it is on"; without the
/// version gate this bug really existed (tension reappeared on every open).
#[test]
fn v6_project_keeps_user_disabled_separation_switch() {
    let mut tl = TimelineState::default();
    let track = tl.tracks[0].id.clone();
    // Non-default tension curve (the migration trigger)
    tl.params_by_root_track
        .entry(track.clone())
        .or_default()
        .extra_curves
        .insert("hifigan_tension".to_string(), vec![0.0, 0.0, 0.6, 0.0]);
    // The user turns it off explicitly
    tl.params_by_root_track
        .get_mut(&track)
        .unwrap()
        .extra_params
        .insert("breath_enabled".to_string(), 0.0);

    // Open as v6: must not rewrite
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

    // Repeated opens must not drift
    tl.migrate_legacy_breath_separation(6);
    tl.migrate_legacy_breath_separation(6);
    let v2 = tl
        .params_by_root_track
        .get(&track)
        .and_then(|e| e.extra_params.get("breath_enabled"))
        .copied();
    assert_eq!(v2, Some(0.0), "reopening a v6 project must stay OFF");
}

/// Old projects (< v6) are still migrated on open and not again in later versions.
#[test]
fn legacy_project_is_migrated_once_then_respects_user() {
    let mut tl = TimelineState::default();
    let track = tl.tracks[0].id.clone();
    tl.params_by_root_track
        .entry(track.clone())
        .or_default()
        .extra_curves
        .insert("hifigan_tension".to_string(), vec![0.0, 0.5, 0.0]);

    // Open as v5 => migration sets it
    tl.migrate_legacy_breath_separation(5);
    assert_eq!(
        tl.params_by_root_track
            .get(&track)
            .and_then(|e| e.extra_params.get("breath_enabled"))
            .copied(),
        Some(1.0),
        "legacy v5 project with edited tension must be migrated ON"
    );

    // The user then turns it off and saves as v6 => reopening must not flip it back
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

/// The threshold must share `TENSION_ACTIVE_EPSILON` (1e-3): invisible values the whole codebase
/// treats as "unedited" must **not** trigger the migration (a wasted HNSEP run).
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
