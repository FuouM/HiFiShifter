use super::types::MAX_RUN_VALUES;
use super::view::run_frame_window;
use super::*;
use crate::state::TrackParamsState;

fn baseline(count: usize) -> RootBaseline {
    RootBaseline {
        frame_period_ms: 5.0,
        pitch_orig: vec![60.0; count],
        dyn_orig: vec![0.5; count],
        tension_orig: vec![0.0; count],
        pitch_key: Some("pitch".into()),
        dyn_key: Some("dyn".into()),
        ready: true,
        revision: 1,
        analysis_pending: false,

        ..Default::default()
    }
}

/// Clipboard window fetch: hands out only the intersecting slice; boundary samples are neither
/// lost nor resampled.
#[test]
fn runs_in_window_hands_out_exactly_the_intersecting_slice() {
    let mut authority = ParamAuthority::default();
    // Pin the frame period: the window arithmetic below is in 10 ms units.
    authority.frame_period_ms = 10.0;
    // 20 frames x 10 ms = project [0.0, 0.2).
    authority
        .write_range("root", "pitch", 0, &[61.0; 20], &[true; 20], 0.0)
        .unwrap();
    // Window [0.05, 0.12) => frames 5..=11, 7 samples. Frame 12 covers [0.12, 0.13), which is
    // outside the window (a closed end would make paste one frame longer than the source).
    let slice = authority.runs_in_window("root", "pitch", 0.05, 0.12);
    assert_eq!(slice.len(), 1);
    assert_eq!(slice[0].values.len(), 7, "窗口终点那一格属于下一段素材");
    assert!((slice[0].placement.start_sec - 0.05).abs() < 1e-9);
    assert_eq!(slice[0].values, vec![61.0; 7]);
    // Window entirely outside the run: nothing handed out.
    assert!(authority
        .runs_in_window("root", "pitch", 0.5, 0.6)
        .is_empty());
    // Reversed / non-finite windows neither panic nor hand out anything.
    assert!(authority
        .runs_in_window("root", "pitch", 0.6, 0.5)
        .is_empty());
    assert!(authority
        .runs_in_window("root", "pitch", f64::NAN, 0.5)
        .is_empty());
}

/// One cell per value: a run covers `[start, start + n*spf)` and holds its last value through
/// the last cell; the first cell after the end belongs to the next material.
#[test]
fn a_run_owns_its_last_cell_and_nothing_after_it() {
    let mut authority = ParamAuthority::default();
    authority.frame_period_ms = 10.0;
    authority
        .write_range(
            "root",
            "pitch",
            0,
            &[61.0, 62.0, 63.0, 64.0],
            &[true; 4],
            0.0,
        )
        .unwrap();
    let run = &authority.roots["root"].runs["pitch_edit"][0];
    assert_eq!(run.value_at_project_sec(0.0), Some(61.0), "首格");
    assert_eq!(
        run.value_at_project_sec(0.035),
        Some(64.0),
        "末格里保持末值"
    );
    assert_eq!(
        run.value_at_project_sec(0.0399),
        Some(64.0),
        "末格的最后一瞬仍是末值"
    );
    assert_eq!(
        run.value_at_project_sec(0.04),
        None,
        "终点之后的第一格属于下一段素材"
    );
    // The view must fit the last cell: 4 cells x 10 ms => at least 4 frames.
    let view = compose_root_view("root", &authority, &baseline(0), 0);
    assert!(
        view.params.pitch_edit.len() >= 4,
        "视图少了末格：{:?}",
        view.params.pitch_edit
    );
    assert_eq!(&view.params.pitch_edit[..4], &[61.0, 62.0, 63.0, 64.0]);
}

#[test]
fn empty_authority_displays_the_current_baseline() {
    let authority = ParamAuthority::default();
    let view = compose_root_view("root", &authority, &baseline(8), 0);
    // 0 = unedited; display/render falls back to pitch_orig, the edit layer does not copy it.
    assert_eq!(view.params.pitch_edit, vec![0.0; 8]);
    assert_eq!(view.params.tension_edit, vec![0.0; 8]);
    assert_eq!(view.params.extra_curves["dyn"], vec![-1.0; 8]);
    assert!(!view.params.pitch_edit_user_modified);
}

#[test]
fn write_pitch_and_dyn_composes_mask_and_display() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range(
            "root",
            "pitch",
            2,
            &[64.0, 65.0, 66.0],
            &[true, true, true],
            0.0,
        )
        .unwrap();
    authority
        .write_range("root", "dyn", 4, &[0.25], &[true], -1.0)
        .unwrap();
    let view = compose_root_view("root", &authority, &baseline(8), 3);
    assert_eq!(&view.params.pitch_edit[2..5], &[64.0, 65.0, 66.0]);
    assert_eq!(view.params.extra_curves["dyn"][4], 0.25);
    assert_eq!(
        view.edited_mask("pitch"),
        [false, false, true, true, true, false, false, false]
    );
    assert_eq!(
        view.edited_mask("dyn"),
        [false, false, false, false, true, false, false, false]
    );
    assert!(view.params.pitch_edit_user_modified);
    assert_eq!(view.authority_revision, authority.revision);
    assert_eq!(view.geometry_revision, 3);
}

#[test]
fn default_values_do_not_create_runs() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range(
            "root",
            "pitch",
            0,
            &[0.0, 5.0, 0.0],
            &[true, true, true],
            0.0,
        )
        .unwrap();
    assert_eq!(authority.root("root").unwrap().runs[PITCH_EDIT].len(), 1);
    authority.restore_range("root", "pitch", 0, 10);
    assert!(authority.roots.is_empty());
}

#[test]
fn later_seq_wins_on_overlap_and_replacement_removes_old_edits() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0, 62.0, 63.0], &[true; 3], 0.0)
        .unwrap();
    authority
        .write_range("root", "pitch", 1, &[70.0], &[true], 0.0)
        .unwrap();
    let view = compose_root_view("root", &authority, &baseline(5), 0);
    assert_eq!(&view.params.pitch_edit[..3], &[61.0, 70.0, 63.0]);
    assert!(view.edited_mask("pitch")[0]);
}

#[test]
fn restore_returns_frames_to_baseline_and_preserves_surrounding_edits() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0; 6], &[true; 6], 0.0)
        .unwrap();
    authority.restore_range("root", "pitch", 2, 2);
    let view = compose_root_view("root", &authority, &baseline(8), 0);
    assert_eq!(
        &view.params.pitch_edit[..6],
        &[61.0, 61.0, 0.0, 0.0, 61.0, 61.0]
    );
    assert_eq!(
        view.edited_mask("pitch")[..6],
        [true, true, false, false, true, true]
    );
}

#[test]
fn empty_range_is_noop_and_oversize_is_rejected() {
    let mut authority = ParamAuthority::default();
    let revision = authority.revision;
    assert_eq!(
        authority
            .write_range("root", "pitch", 3, &[], &[], 0.0)
            .unwrap(),
        revision
    );
    let values = vec![61.0; MAX_RUN_VALUES + 1];
    let present = vec![true; MAX_RUN_VALUES + 1];
    assert!(authority
        .write_range("root", "pitch", 0, &values, &present, 0.0)
        .is_err());
    assert_eq!(authority.revision, revision);
}

#[test]
fn content_hash_is_stable_and_revision_is_monotonic() {
    let mut authority = ParamAuthority::default();
    let before = authority.content_hash();
    authority
        .write_range("root", "pitch", 0, &[61.0], &[true], 0.0)
        .unwrap();
    assert_ne!(before, authority.content_hash());
    let revision = authority.revision;
    authority.restore_range("none", "pitch", 0, 10);
    assert_eq!(authority.revision, revision, "no-op restore must not bump");
    authority.restore_range("root", "pitch", 0, 1);
    assert!(authority.revision > revision);
}

/// Round 3 K1: runs outside every clip (anywhere in the project) must be erasable.
#[test]
fn restore_outside_every_clip_erases_the_run() {
    let mut authority = ParamAuthority::default();
    // Frame 2000 = 10 s (fp = 5 ms), far beyond any clip end.
    authority
        .write_range("root", "pitch", 2000, &[61.0; 10], &[true; 10], 0.0)
        .unwrap();
    assert!(authority.has_runs_in("root", "pitch", 2000, 10));
    let (revision, changed) = authority.restore_range("root", "pitch", 2000, 10);
    assert!(changed, "擦掉一条真实存在的 run 必须报告 changed");
    assert!(revision > 0);
    assert!(authority.roots.is_empty());
    assert!(!authority.has_runs_in("root", "pitch", 2000, 10));
}

/// Round 3 K2: a range beyond the project end is still a valid erase domain.
#[test]
fn restore_beyond_project_end_is_not_a_noop() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 500_000, &[70.0], &[true], 0.0)
        .unwrap();
    let (_, changed) = authority.restore_range("root", "pitch", 500_000, 1);
    assert!(changed);
    assert!(authority.is_pristine());
}

/// Round 3 K3: repeated erase is idempotent; the second must report `changed == false`.
#[test]
fn restore_is_idempotent_and_reports_changed() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0; 4], &[true; 4], 0.0)
        .unwrap();
    let (first_rev, first) = authority.restore_range("root", "pitch", 0, 4);
    assert!(first);
    let (second_rev, second) = authority.restore_range("root", "pitch", 0, 4);
    assert!(!second, "第二次擦同一个区间不能再报告 changed");
    assert_eq!(first_rev, second_rev, "no-op 不得推进 revision");
}

/// Round 3 K4: with no clip on the track, runs must still display
/// (`baseline.frame_count() == 0` means "no analysis", not "no frames to show").
#[test]
fn compose_keeps_runs_outside_clips_visible() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 100, &[55.0, 56.0, 57.0], &[true; 3], 0.0)
        .unwrap();
    let empty = RootBaseline {
        frame_period_ms: 5.0,
        ready: true,
        pitch_key: Some("k".into()),
        ..Default::default()
    };
    let view = compose_root_view("root", &authority, &empty, 0);
    assert!(view.params.pitch_edit.len() >= 103);
    assert_eq!(&view.params.pitch_edit[100..103], &[55.0, 56.0, 57.0]);
    assert_eq!(&view.edited_mask("pitch")[100..103], &[true, true, true]);
}

/// Round 3 K5: write then erase the same stroke returns the authority to pristine.
#[test]
fn write_then_restore_round_trip_leaves_no_runs() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 10, &[61.0, 62.0], &[true, true], 0.0)
        .unwrap();
    let (_, changed) = authority.restore_range("root", "pitch", 10, 2);
    assert!(changed);
    assert!(authority.is_pristine(), "空根必须被清掉");
    assert_eq!(authority.roots.len(), 0);
}

/// Round 3 K6: empty ranges / missing roots are always `false`.
#[test]
fn has_runs_in_is_false_for_an_empty_range() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0], &[true], 0.0)
        .unwrap();
    assert!(!authority.has_runs_in("root", "pitch", 0, 0));
    assert!(!authority.has_runs_in("missing", "pitch", 0, 10));
    assert!(!authority.has_runs_in("root", "tension", 0, 10));
    assert!(authority.has_runs_in("root", "pitch", 0, 1));
}

/// Round 3 K7: host split clones the parent's overlap into the child at the new offset.
#[test]
fn inherit_range_copies_the_overlap_and_offsets_it() {
    let mut authority = ParamAuthority::default();
    // Parent: one 61.0 run on frames 100..200 (0.5 s .. 1.0 s).
    authority
        .write_range("root", "pitch", 100, &[61.0; 100], &[true; 100], 0.0)
        .unwrap();
    // The child is cut from the parent at frame 150 (0.75 s) and moved to 0.25 s.
    let revision = authority.inherit_range("root", "pitch", 150, 50, 50, 50);
    assert!(revision > 0);
    let runs = &authority.root("root").unwrap().runs[PITCH_EDIT];
    assert_eq!(runs.len(), 2, "父段与子段各一条");
    // The child lands on frames 50..100 with identical values.
    let child = runs
        .iter()
        .find(|run| (run.placement.start_sec - 0.25).abs() < 1e-9)
        .expect("子段必须落在 0.25 s");
    assert_eq!(child.values.len(), 50);
    assert!(child.values.iter().all(|value| *value == 61.0));
}

/// Track settings must survive display composition (round 5 P1). Regression: `display()`
/// rebuilt `TrackParamsState` with `..Default::default()`, wiping `extra_params`; see
/// `docs/backend/hifishifter-kernel/editor/param_authority.md`.
#[test]
fn compose_root_view_preserves_static_track_params() {
    let mut base = baseline(8);
    base.extra_params.insert("breath_enabled".into(), 1.0);
    base.extra_params.insert("synth_mode".into(), 2.0);
    // Empty authority: no curve overrides, only the baseline supplies content (the case where
    // settings are most easily lost).
    let view = compose_root_view("root", &ParamAuthority::default(), &base, 0);
    assert_eq!(
        view.params.extra_params.len(),
        2,
        "显示合成丢了轨道设置：{:?}",
        view.params.extra_params
    );
    assert_eq!(view.params.extra_params.get("breath_enabled"), Some(&1.0));
    assert_eq!(view.params.extra_params.get("synth_mode"), Some(&2.0));

    // Also kept with overrides: curves come from the authority, settings from the baseline.
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0; 4], &[true; 4], 0.0)
        .unwrap();
    let view = compose_root_view("root", &authority, &base, 0);
    assert_eq!(view.params.extra_params.get("breath_enabled"), Some(&1.0));
    assert_eq!(&view.params.pitch_edit[..4], &[61.0; 4]);
}

/// A baseline built from the parameter table keeps the settings too (first frame of cold restore).
#[test]
fn a_baseline_built_from_params_keeps_the_track_settings() {
    let params = TrackParamsState {
        frame_period_ms: 5.0,
        extra_params: std::collections::HashMap::from([
            ("breath_enabled".to_string(), 1.0),
            ("hifigan_tension".to_string(), 1.0),
        ]),
        ..Default::default()
    };
    let base = RootBaseline::from_params(&params);
    assert_eq!(base.extra_params.len(), 2);
    let view = compose_root_view("root", &ParamAuthority::default(), &base, 0);
    assert_eq!(view.params.extra_params, params.extra_params);
}

#[test]
fn a_bad_run_is_quarantined_alone() {
    let mut authority = ParamAuthority::default();
    authority
        .write_range("root", "pitch", 0, &[61.0], &[true], 0.0)
        .unwrap();
    authority.root_mut("root").runs.insert(
        "pitch_edit".into(),
        vec![PlacedRun::new(
            9,
            9,
            vec![0.0],
            RunPlacement {
                start_sec: 0.0,
                seconds_per_frame: 0.005,
            },
        )],
    );
    let report = authority.sanitize();
    assert_eq!(report.dropped_runs, 1);
    assert!(authority.roots.is_empty());
}
/// Invariant: the scan window depends only on the run, not on project length. A 10-cell run at
/// 100 s in a million-frame project scans only its own 10 cells plus one cell of slack; too wide
/// wastes work, too narrow drops part of the edit line.
#[test]
fn the_run_scan_window_is_bounded_by_the_run() {
    let run = PlacedRun::new(
        1,
        1,
        vec![1.0; 10],
        RunPlacement {
            start_sec: 100.0,
            seconds_per_frame: 0.01,
        },
    );
    let window = run_frame_window(&run, 10.0, 1_000_000);
    assert_eq!(window.start, 10_000);
    assert_eq!(window.end, 10_011, "10 格 + 1 格余量");
}

/// Invariant: windowed scanning changes no value. The reference is the old full per-run scan;
/// results must match frame by frame (off-grid starts, interpolated sampling, multiple runs).
#[test]
fn the_windowed_run_scan_matches_a_full_scan() {
    let frames = 400usize;
    let fp = 10.0f64; // 100 frames / s
    let baseline = RootBaseline {
        frame_period_ms: fp,
        pitch_orig: vec![100.0; frames],
        ready: true,
        ..Default::default()
    };
    let runs = vec![
        // Start 0.55 s is off-grid (grid point 0.56 s), covering up to 0.85 s.
        PlacedRun::new(
            1,
            1,
            vec![120.0; 30],
            RunPlacement {
                start_sec: 0.55,
                seconds_per_frame: 0.01,
            },
        ),
        // The next segment, checking "one run ends, the next starts right away".
        PlacedRun::new(
            2,
            2,
            vec![80.0; 60],
            RunPlacement {
                start_sec: 2.0,
                seconds_per_frame: 0.01,
            },
        ),
        // 5 ms sampling (twice as fine as the grid): must interpolate.
        PlacedRun::new(
            3,
            3,
            vec![90.0, 110.0, 130.0],
            RunPlacement {
                start_sec: 3.0,
                seconds_per_frame: 0.005,
            },
        ),
    ];
    let mut root = RootParamAuthority::default();
    root.runs.insert(PITCH_EDIT.to_owned(), runs.clone());
    let mut authority = ParamAuthority::default();
    authority.frame_period_ms = fp;
    authority.roots.insert("root".to_owned(), root);

    let view = compose_root_view("root", &authority, &baseline, 0);

    // Reference: the old approach (each run scanned from 0 to count).
    let mut expected = vec![0.0f32; frames];
    let mut mask = vec![false; frames];
    let mut ordered = runs.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|run| (run.seq, run.id));
    for run in ordered {
        for frame in 0..frames {
            let sec = frame as f64 * fp / 1000.0;
            let Some(value) = run.value_at_project_sec(sec) else {
                continue;
            };
            if !is_edited_value(PITCH_EDIT, value, default_value_for_key(PITCH_EDIT)) {
                continue;
            }
            expected[frame] = value;
            mask[frame] = true;
        }
    }
    assert_eq!(view.params.pitch_edit, expected);
    assert_eq!(view.edited.get(PITCH_EDIT), Some(&mask));
}
