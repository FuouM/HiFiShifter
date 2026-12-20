use super::*;

fn shape(shape: f64) -> ClipStatePatch {
    ClipStatePatch {
        fade_in_shape: Some(shape),
        ..Default::default()
    }
}
fn curvature(dir: f64) -> ClipStatePatch {
    ClipStatePatch {
        fade_in_dir: Some(dir),
        ..Default::default()
    }
}
fn s_param(value: f64) -> ClipStatePatch {
    ClipStatePatch {
        fade_in_s: Some(value),
        ..Default::default()
    }
}

/// A patch without fade-axis fields is always valid: length/position edits must not be blocked.
#[test]
fn patches_without_fade_axes_are_always_accepted() {
    let patch = ClipStatePatch {
        length_sec: Some(1.),
        ..Default::default()
    };
    for axes in [None, Some(true), Some(false)] {
        assert!(validate_fade_axes(axes, &patch).is_ok(), "{axes:?}");
    }
}

/// An unreadable version is always rejected: do not guess which axis is authoritative.
#[test]
fn an_unknown_axis_set_rejects_every_fade_axis_write() {
    for patch in [shape(3.), curvature(0.5), s_param(0.2)] {
        assert!(validate_fade_axes(None, &patch).is_err());
    }
}

/// Old-axis host (<=7.80): shape and curvature can be written, the S parameter cannot (it exists
/// only on the new axis).
#[test]
fn legacy_hosts_take_the_shape_and_curvature_but_not_the_s_parameter() {
    assert!(validate_fade_axes(Some(false), &shape(3.)).is_ok());
    assert!(validate_fade_axes(Some(false), &curvature(0.5)).is_ok());
    let error = validate_fade_axes(Some(false), &s_param(0.2)).expect_err("S 必须被拒绝");
    assert!(error.contains("7.81"), "{error}");
}

/// New-axis host (>=7.81): curvature, S and shape presets can all be written. The preset ->
/// (curvature, S) mapping is now measured (`hifishifter_kernel::fade_axes`).
#[test]
fn continuous_axis_hosts_take_curvature_s_and_shape_presets() {
    assert!(validate_fade_axes(Some(true), &curvature(0.5)).is_ok());
    assert!(validate_fade_axes(Some(true), &s_param(-0.25)).is_ok());
    for preset in 0..7 {
        assert!(
            validate_fade_axes(Some(true), &shape(preset as f64)).is_ok(),
            "preset {preset}"
        );
    }
}

/// Shape numbers outside the table must be rejected: the host silently turns an out-of-range
/// value into another shape (measured: writing `5.1` reads back `SHAPE=7`).
#[test]
fn continuous_axis_hosts_reject_shapes_outside_the_measured_table() {
    for value in [-1.0, 7.0, 1.1, 5.1, 6.5] {
        let error = validate_fade_axes(Some(true), &shape(value)).expect_err("表外形状必须被拒绝");
        assert!(error.contains("unknown fade shape"), "{error}");
    }
}

/// On old-axis hosts the shape is still an integer preset id and does not use that table.
#[test]
fn legacy_hosts_keep_accepting_plain_shape_indices() {
    assert!(validate_fade_axes(Some(false), &shape(6.)).is_ok());
}

#[test]
fn every_fade_axis_field_triggers_validation() {
    for patch in [
        ClipStatePatch {
            fade_out_shape: Some(4.),
            ..Default::default()
        },
        ClipStatePatch {
            fade_out_dir: Some(0.1),
            ..Default::default()
        },
        ClipStatePatch {
            fade_out_s: Some(0.1),
            ..Default::default()
        },
    ] {
        assert!(validate_fade_axes(None, &patch).is_err(), "{patch:?}");
    }
}
