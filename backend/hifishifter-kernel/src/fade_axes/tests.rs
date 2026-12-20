use super::*;

/// 读入**提交进仓**的实测原始数据：`tests/fixtures/fade-axis-7.82.json`
/// （REAPER 7.82/x64）。
///
/// 【为什么不内联一份拷贝】内联字面量的话，绑定测试又退化成"常数等于自己"：
/// 改表时顺手改字面量就能变绿，证据与实现各走各的。读原始数据才把表**绑在证据上**
/// —— 证据缺失、或被改动到与表不符，都会失败，而不是静默通过。
fn fade_axis_capture() -> serde_json::Value {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fade-axis-7.82.json");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_slice(&bytes).expect("parse fade-axis capture")
}

/// 表必须与实测数据逐行一致：`legacy_shape_only` 用例里写 `C_FADEINSHAPE = k`
/// 后读回的 `(D_FADEINDIR_NEW, D_FADEINDIR2_NEW)`。
///
/// 改 `HOST_FADE_PRESET_AXES` 必须同时改 `tests/fixtures/fade-axis-7.82.json`
/// 以及前端同源的 `hostFadeAxes.test.ts` 绑定 —— 否则这条测试红。
#[test]
fn preset_table_matches_the_committed_capture() {
    let capture = fade_axis_capture();
    let case = capture["cases"]
        .as_array()
        .expect("cases array")
        .iter()
        .find(|case| case["case"] == "legacy_shape_only")
        .expect("legacy_shape_only case");
    let mut measured: Vec<(usize, (f64, f64))> = Vec::new();
    for sample in case["samples"].as_array().expect("samples array") {
        let written: f64 = sample["written"]
            .as_str()
            .expect("written is a string")
            .parse()
            .expect("written parses as f64");
        // 小数变体（1.1 / 5.1）不是预设，不参与本表。
        if written.fract() != 0.0 || !(0.0..HOST_FADE_PRESET_AXES.len() as f64).contains(&written) {
            continue;
        }
        let after = &sample["after"];
        measured.push((
            written as usize,
            (
                after["D_FADEINDIR_NEW"]
                    .as_f64()
                    .expect("curvature reading"),
                after["D_FADEINDIR2_NEW"].as_f64().expect("S reading"),
            ),
        ));
    }
    measured.sort_by_key(|(index, _)| *index);
    assert_eq!(
        measured.len(),
        HOST_FADE_PRESET_AXES.len(),
        "capture must cover every preset 0..=6"
    );
    for (index, (curvature, s)) in measured {
        let (expected_c, expected_s) = HOST_FADE_PRESET_AXES[index];
        assert!(
            (curvature - expected_c).abs() < 1e-9 && (s - expected_s).abs() < 1e-9,
            "preset {index}: capture ({curvature}, {s}) vs table ({expected_c}, {expected_s})"
        );
    }
}

/// 交叉验证：实测 baseline（全新 item）的读数就是预设 1（`c=0.5`、`S=0`）。
/// 与上一条同源 —— 都读同一份证据，而不是各自内联。
#[test]
fn the_captured_baseline_is_preset_one() {
    let baseline = &fade_axis_capture()["baseline"];
    let curvature = baseline["D_FADEINDIR_NEW"]
        .as_f64()
        .expect("curvature reading");
    let s = baseline["D_FADEINDIR2_NEW"].as_f64().expect("S reading");
    assert_eq!(host_fade_preset_for_axes(curvature, s), Some(1.0));
}

/// 预设 0/1/2/3/4 只在 curvature 轴上，5/6 只在 S 轴上 —— 两轴正交，
/// 这是"新轴能完整表达七个预设"的全部理由，值得单独钉一条。
#[test]
fn presets_split_cleanly_across_the_two_axes() {
    for (index, (curvature, s)) in HOST_FADE_PRESET_AXES.iter().enumerate() {
        match index {
            0..=4 => assert_eq!(*s, 0.0, "preset {index} must not use the S axis"),
            5 | 6 => assert_eq!(*curvature, 0.0, "preset {index} must not use curvature"),
            _ => unreachable!(),
        }
    }
}

/// 实测：全新 item 的默认读数就是预设 1（`SHAPE=1`、`c=0.5`、`S=0`）。
#[test]
fn the_host_default_is_preset_one() {
    assert_eq!(host_fade_preset_axes(1.0), Some((0.5, 0.0)));
    assert_eq!(host_fade_preset_for_axes(0.5, 0.0), Some(1.0));
}

#[test]
fn round_trips_every_preset() {
    for shape in 0..7 {
        let (curvature, s) = host_fade_preset_axes(shape as f64).expect("preset in table");
        assert_eq!(host_fade_preset_for_axes(curvature, s), Some(shape as f64));
    }
}

/// 越界与小数形状一律拒绝：宿主会把它们静默变成别的形状（实测 `5.1` → `SHAPE=7`）。
#[test]
fn rejects_shapes_outside_the_table() {
    for shape in [-1.0, 7.0, 1.1, 5.1, 6.5, f64::NAN, f64::INFINITY] {
        assert_eq!(host_fade_preset_axes(shape), None, "shape {shape}");
    }
}

/// 不在表内的 `(c, S)` 是常态（用户拖过滑杆），不是错误。
#[test]
fn axes_outside_the_table_are_not_an_error() {
    for (curvature, s) in [(0.25, 0.0), (0.0, -1.0), (-0.5, 0.5), (0.75, 0.0)] {
        assert_eq!(host_fade_preset_for_axes(curvature, s), None);
    }
    assert_eq!(host_fade_preset_for_axes(f64::NAN, 0.0), None);
    assert_eq!(host_fade_preset_for_axes(0.0, f64::INFINITY), None);
}

/// 实测：`(0.5, -1)` 与 `(-1, -1)` 都被宿主读成 `SHAPE=5`，即宿主的 `SHAPE`
/// 是**多对一粗分类**。本函数刻意不做那种分类 —— 只认表内的精确匹配。
#[test]
fn matching_stays_exact_rather_than_copying_the_hosts_coarse_classification() {
    assert_eq!(host_fade_preset_for_axes(0.5, -1.0), None);
    assert_eq!(host_fade_preset_for_axes(-1.0, -1.0), None);
}
