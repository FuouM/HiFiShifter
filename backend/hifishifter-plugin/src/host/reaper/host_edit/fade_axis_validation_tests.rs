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

/// 不含淡变轴字段的补丁永远合法 —— 长度/位置编辑不该被轴语义拦住。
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

/// 版本读不出来时一律拒绝：不猜哪套轴是权威的。
#[test]
fn an_unknown_axis_set_rejects_every_fade_axis_write() {
    for patch in [shape(3.), curvature(0.5), s_param(0.2)] {
        assert!(validate_fade_axes(None, &patch).is_err());
    }
}

/// 旧轴宿主（≤7.80）：形状与曲率可以写，S 参数不行（它只存在于新轴）。
#[test]
fn legacy_hosts_take_the_shape_and_curvature_but_not_the_s_parameter() {
    assert!(validate_fade_axes(Some(false), &shape(3.)).is_ok());
    assert!(validate_fade_axes(Some(false), &curvature(0.5)).is_ok());
    let error = validate_fade_axes(Some(false), &s_param(0.2)).expect_err("S 必须被拒绝");
    assert!(error.contains("7.81"), "{error}");
}

/// 新轴宿主（≥7.81）：曲率、S、以及**形状预设**都可以写。
///
/// 形状此前被拒绝，理由是"预设 → (curvature, S) 的映射尚未校准"。该映射现已实测
/// 落地（`hifishifter_kernel::fade_axes`），所以预设按钮在新轴宿主上也能用。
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

/// 表外的形状号必须拒绝。宿主对越界值不会报错，而是静默变成别的形状 ——
/// 实测写 `5.1` 读回 `SHAPE=7`。
/// 宁可报错，也不要用户点了 A 得到 B。
#[test]
fn continuous_axis_hosts_reject_shapes_outside_the_measured_table() {
    for value in [-1.0, 7.0, 1.1, 5.1, 6.5] {
        let error = validate_fade_axes(Some(true), &shape(value)).expect_err("表外形状必须被拒绝");
        assert!(error.contains("unknown fade shape"), "{error}");
    }
}

/// 旧轴宿主上形状仍是整数预设号，不走那张表 —— 旧轴宿主本来就有形状号。
#[test]
fn legacy_hosts_keep_accepting_plain_shape_indices() {
    assert!(validate_fade_axes(Some(false), &shape(6.)).is_ok());
}

/// 任一淡变轴字段都会触发校验（不能只检查 `fade_in_*`）。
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
