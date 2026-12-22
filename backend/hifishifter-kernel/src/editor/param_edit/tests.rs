use super::*;

fn params(frame_ms: f64) -> TrackParamsState {
    TrackParamsState {
        frame_period_ms: frame_ms,
        ..Default::default()
    }
}

#[test]
fn extracts_every_nonzero_pitch_frame_as_an_explicit_edit() {
    let mut p = params(5.0);
    p.pitch_orig = vec![60.0, 61.0, 62.0, 0.0];
    p.pitch_edit = vec![60.0, 63.0, 62.0, 64.0];
    p.pitch_edit_user_modified = true;
    let edits = extract_edit_curves(&p);
    let pitch = edits.get("pitch_edit").unwrap();
    assert_eq!(pitch.runs.len(), 1, "all four frames are explicit targets");
    assert_eq!(pitch.runs[0].first_frame, 0);
    assert_eq!(pitch.runs[0].values, vec![60.0, 63.0, 62.0, 64.0]);
}

#[test]
fn pitch_edit_equal_to_orig_is_still_an_edit() {
    let mut p = params(5.0);
    p.pitch_orig = vec![60.0; 4];
    p.pitch_edit = vec![60.0; 4];
    p.pitch_edit_user_modified = true;
    let edits = extract_edit_curves(&p);
    assert!(
        !edits.is_empty(),
        "a target that equals the analysis baseline is still an explicit target"
    );
    assert_eq!(
        edits.get("pitch_edit").unwrap().runs[0].values,
        vec![60.0; 4]
    );
}

#[test]
fn extracts_dyn_tension_and_extras_with_their_own_pads() {
    let mut p = params(5.0);
    p.extra_curves.insert("dyn".into(), vec![-1.0, 0.5, 0.75]);
    p.extra_curves.insert("volume".into(), vec![1.0, 0.8, 1.0]);
    p.tension_edit = vec![0.0, 0.25, 0.0];
    let edits = extract_edit_curves(&p);
    assert_eq!(
        edits.get("extra:dyn").unwrap().runs[0].values,
        vec![0.5, 0.75]
    );
    assert_eq!(edits.get("extra:volume").unwrap().runs[0].first_frame, 1);
    assert_eq!(
        edits.get("tension_edit").unwrap().runs[0].values,
        vec![0.25]
    );
}

#[test]
fn runs_do_not_interpolate_across_gaps() {
    let curve = EditCurve {
        frame_ms: 5.0,
        runs: vec![
            EditRun {
                first_frame: 0,
                values: vec![1.0],
                anchor: None,
            },
            EditRun {
                first_frame: 10,
                values: vec![3.0],
                anchor: None,
            },
        ],
    };
    assert_eq!(curve.value_at(0.0, "tension_edit"), Some(1.0));
    assert_eq!(curve.value_at(5.0, "tension_edit"), None);
    assert_eq!(curve.value_at(10.0, "tension_edit"), Some(3.0));
}

#[test]
fn replace_range_splits_and_removes_only_covered_frames() {
    let mut curve = EditCurve {
        frame_ms: 5.0,
        runs: vec![EditRun {
            first_frame: 10,
            values: vec![1.0; 10],
            anchor: None,
        }],
    };
    curve.remove_range(12, 15);
    assert_eq!(curve.runs[0].first_frame, 10);
    assert_eq!(curve.runs[0].values.len(), 2);
    assert_eq!(curve.runs[1].first_frame, 16);
    assert_eq!(curve.runs[1].values.len(), 4);
}

#[test]
fn compose_marks_only_explicit_frames() {
    let edit = EditCurve {
        frame_ms: 5.0,
        runs: vec![EditRun {
            first_frame: 2,
            values: vec![9.0],
            anchor: None,
        }],
    };
    let (values, edited) = compose_curve("tension_edit", &[0.0; 5], Some(&edit), |frame| {
        Some(frame as f64)
    });
    assert_eq!(values, vec![0.0, 0.0, 9.0, 0.0, 0.0]);
    assert_eq!(edited, vec![false, false, true, false, false]);
}

#[test]
fn stretch_window_keeps_edits_sparse_and_scales_the_run() {
    let curve = EditCurve {
        frame_ms: 5.0,
        runs: vec![EditRun {
            first_frame: 0,
            values: vec![60.0, 62.0, 64.0],
            anchor: None,
        }],
    };
    let stretched = curve.stretch_window(0.0, 2.0, 0.0, 4.0, "pitch_edit");
    assert_eq!(stretched.value_at(0.0, "pitch_edit"), Some(60.0));
    assert_eq!(stretched.value_at(1.0, "pitch_edit"), Some(61.0));
    assert_eq!(stretched.value_at(2.0, "pitch_edit"), Some(62.0));
    assert_eq!(stretched.value_at(3.0, "pitch_edit"), Some(63.0));
    assert_eq!(stretched.value_at(4.0, "pitch_edit"), Some(64.0));
}

#[test]
fn reverse_window_mirrors_run_order() {
    let curve = EditCurve {
        frame_ms: 5.0,
        runs: vec![EditRun {
            first_frame: 0,
            values: vec![60.0, 62.0, 64.0],
            anchor: None,
        }],
    };
    let reversed = curve.reverse_window(0.0, 2.0, "pitch_edit");
    assert_eq!(reversed.value_at(0.0, "pitch_edit"), Some(64.0));
    assert_eq!(reversed.value_at(1.0, "pitch_edit"), Some(62.0));
    assert_eq!(reversed.value_at(2.0, "pitch_edit"), Some(60.0));
}
fn anchor(root: &str, start: f64, duration: f64, source: f64, reversed: bool) -> EditAnchor {
    EditAnchor {
        root: root.to_owned(),
        project_start_sec: start,
        project_duration_sec: duration,
        source_start_sec: source,
        source_duration_sec: duration,
        reversed,
    }
}

#[test]
fn an_anchor_maps_project_and_source_in_both_directions() {
    let forward = anchor("root", 2.0, 4.0, 10.0, false);
    assert_eq!(forward.project_to_source(2.0), Some(10.0));
    assert_eq!(forward.project_to_source(4.0), Some(12.0));
    assert_eq!(forward.project_to_source(6.0), Some(14.0));
    assert_eq!(forward.project_to_source(6.5), None);
    assert_eq!(forward.source_to_project(12.0), Some(4.0));

    let reversed = anchor("root", 2.0, 4.0, 10.0, true);
    assert_eq!(reversed.project_to_source(2.0), Some(14.0));
    assert_eq!(reversed.project_to_source(6.0), Some(10.0));
    assert_eq!(reversed.source_to_project(14.0), Some(2.0));
}

#[test]
fn an_anchored_run_keeps_its_project_position_after_a_move() {
    // The user draws one cell of 64 at 4 s; the clip is then moved to 10 s.
    let mut curve = EditCurve::new(5.0);
    curve.runs.push(EditRun::anchored(800, vec![64.0], 0));
    let pinned = anchor("root", 4.0, 0.005, 4.0, false);
    // The pinned stroke still appears only on the project time it was drawn on.
    let (values, edited) =
        compose_curve_in_layer("pitch_edit", &[60.0; 3], Some(&curve), Some(0), |frame| {
            pinned
                .project_to_source(4.0 + frame as f64 * 0.005)
                .map(|source_sec| source_sec * 1000.0 / 5.0)
        });
    assert_eq!(values, vec![64.0, 60.0, 60.0]);
    assert_eq!(edited, vec![true, false, false]);
    // The unanchored layer does not see it: when locked, the stroke must follow the material.
    assert_eq!(curve.value_at_in_layer(800.0, "pitch_edit", None), None);
    assert_eq!(
        curve.value_at_in_layer(800.0, "pitch_edit", Some(0)),
        Some(64.0)
    );
}

#[test]
fn two_runs_over_the_same_source_with_different_anchors_stay_apart() {
    let mut curve = EditCurve::new(5.0);
    curve.runs.push(EditRun::new(0, vec![61.0]));
    curve.runs.push(EditRun::anchored(0, vec![64.0], 0));
    // Any-layer sampling follows composition priority: anchored beats unanchored (see `Rank`).
    // Per-layer reads still return their own values: the two layers never override each other.
    assert_eq!(curve.value_at(0.0, "pitch_edit"), Some(64.0));
    assert_eq!(curve.value_at_in_layer(0.0, "pitch_edit", None), Some(61.0));
    assert_eq!(
        curve.value_at_in_layer(0.0, "pitch_edit", Some(0)),
        Some(64.0)
    );
    assert_eq!(curve.runs_in_layer(None).count(), 1);
    assert_eq!(curve.runs_in_layer(Some(0)).count(), 1);
}

#[test]
fn anchors_are_deduplicated_by_window() {
    let mut set = EditCurveSet::default();
    let first = set.intern_anchor(&anchor("root", 1.0, 2.0, 3.0, false));
    let again = set.intern_anchor(&anchor("root", 1.0, 2.0, 3.0, false));
    let other = set.intern_anchor(&anchor("root", 5.0, 2.0, 3.0, false));
    assert_eq!(first, again);
    assert_ne!(first, other);
    assert_eq!(set.anchors.len(), 2);
}

#[test]
fn a_layer_survives_range_edits_and_shifts() {
    let mut curve = EditCurve::new(5.0);
    curve.runs.push(EditRun::anchored(10, vec![64.0, 65.0], 3));
    curve.remove_range_in_layer(11, 11, Some(3));
    assert_eq!(curve.runs.len(), 1);
    assert_eq!(curve.runs[0].values, vec![64.0]);
    assert!(curve.shift_by(5));
    assert_eq!(curve.runs[0].first_frame, 15);
    assert_eq!(curve.runs[0].anchor, Some(3));
    // The other layer is unaffected.
    curve.remove_range_in_layer(0, 100, None);
    assert_eq!(curve.runs.len(), 1);
}

#[test]
fn normalize_layer_merges_adjacent_and_trims_overlap() {
    let mut curve = EditCurve::new(5.0);
    curve.runs.push(EditRun::new(0, vec![1.0, 2.0]));
    curve.runs.push(EditRun::new(2, vec![3.0]));
    curve.runs.push(EditRun::new(1, vec![9.0, 9.0]));
    curve.normalize();
    assert_eq!(curve.runs.len(), 1, "相邻的 run 必须合并成一条");
    // On overlap the first-written run is kept (the original samples) and the later one keeps
    // only its uncovered tail, so pinning two layers into one never loses a frame.
    assert_eq!(curve.runs[0].values, vec![1.0, 2.0, 9.0]);
}

#[test]
fn remove_frames_everywhere_clears_every_layer() {
    let mut curve = EditCurve::new(5.0);
    curve.runs.push(EditRun::new(0, vec![1.0; 5]));
    curve.runs.push(EditRun::anchored(0, vec![2.0; 5], 0));
    let frames = std::collections::BTreeSet::from([1_usize, 3]);
    curve.remove_frames_everywhere(&frames);
    for layer in [None, Some(0)] {
        let values = curve.frame_values_in_layer(layer);
        assert_eq!(values.keys().copied().collect::<Vec<_>>(), vec![0, 2, 4]);
    }
}

#[test]
fn end_frame_is_the_max_over_all_layers() {
    let mut curve = EditCurve::new(5.0);
    curve.runs.push(EditRun::new(0, vec![1.0]));
    curve.runs.push(EditRun::anchored(10, vec![2.0, 2.0], 0));
    assert_eq!(curve.end_frame(), Some(11), "末端取所有层的最大值");
}

#[test]
fn value_at_in_layer_is_correct_with_interleaved_layers() {
    let mut curve = EditCurve::new(5.0);
    curve.runs.push(EditRun::new(0, vec![1.0, 1.0]));
    curve.runs.push(EditRun::anchored(0, vec![2.0, 2.0], 0));
    curve.runs.push(EditRun::new(10, vec![3.0]));
    curve.runs.sort_by_key(|run| (run.first_frame, run.anchor));
    assert_eq!(curve.value_at_in_layer(0.0, "pitch_edit", None), Some(1.0));
    assert_eq!(
        curve.value_at_in_layer(0.0, "pitch_edit", Some(0)),
        Some(2.0)
    );
    assert_eq!(curve.value_at_in_layer(10.0, "pitch_edit", None), Some(3.0));
}

#[test]
fn layers_lists_follow_first_then_anchors_in_order() {
    let mut curve = EditCurve::new(5.0);
    curve.runs.push(EditRun::anchored(0, vec![1.0], 2));
    curve.runs.push(EditRun::new(0, vec![1.0]));
    curve.runs.push(EditRun::anchored(0, vec![1.0], 0));
    assert_eq!(curve.layers(), vec![None, Some(0), Some(2)]);
}
