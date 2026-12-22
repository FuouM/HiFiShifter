use super::*;

/// Reads the committed raw measurement `tests/fixtures/fade-axis-7.82.json` (REAPER 7.82/x64).
/// Not an inlined copy: a literal would degrade the binding test to "a constant equals itself"
/// and turn green when edited along with the table; reading the raw data binds the table to its
/// evidence, so missing or altered evidence fails instead of passing silently.
fn fade_axis_capture() -> serde_json::Value {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fade-axis-7.82.json");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_slice(&bytes).expect("parse fade-axis capture")
}

/// The table must match the measured data row by row: after writing `C_FADEINSHAPE = k` in the
/// `legacy_shape_only` case, the read-back `(D_FADEINDIR_NEW, D_FADEINDIR2_NEW)`. Changing
/// `HOST_FADE_PRESET_AXES` requires changing `tests/fixtures/fade-axis-7.82.json` and the
/// frontend's `hostFadeAxes.test.ts` binding too, or this test fails.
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
        // Fractional variants (1.1 / 5.1) are not presets and are not part of this table.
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

/// Cross-check: the measured baseline (fresh item) reading is preset 1 (`c=0.5`, `S=0`). Same
/// source as the previous test: both read the same evidence instead of inlining it.
#[test]
fn the_captured_baseline_is_preset_one() {
    let baseline = &fade_axis_capture()["baseline"];
    let curvature = baseline["D_FADEINDIR_NEW"]
        .as_f64()
        .expect("curvature reading");
    let s = baseline["D_FADEINDIR2_NEW"].as_f64().expect("S reading");
    assert_eq!(host_fade_preset_for_axes(curvature, s), Some(1.0));
}

/// Presets 0/1/2/3/4 lie only on the curvature axis and 5/6 only on the S axis; the axes are
/// orthogonal, which is the whole reason the new axes can express all seven presets.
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

/// Measured: a fresh item's default reading is preset 1 (`SHAPE=1`, `c=0.5`, `S=0`).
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

/// Out-of-range and fractional shapes are rejected: the host silently turns them into another
/// shape (measured: `5.1` -> `SHAPE=7`).
#[test]
fn rejects_shapes_outside_the_table() {
    for shape in [-1.0, 7.0, 1.1, 5.1, 6.5, f64::NAN, f64::INFINITY] {
        assert_eq!(host_fade_preset_axes(shape), None, "shape {shape}");
    }
}

/// A `(c, S)` outside the table is normal (the user dragged a slider), not an error.
#[test]
fn axes_outside_the_table_are_not_an_error() {
    for (curvature, s) in [(0.25, 0.0), (0.0, -1.0), (-0.5, 0.5), (0.75, 0.0)] {
        assert_eq!(host_fade_preset_for_axes(curvature, s), None);
    }
    assert_eq!(host_fade_preset_for_axes(f64::NAN, 0.0), None);
    assert_eq!(host_fade_preset_for_axes(0.0, f64::INFINITY), None);
}

/// Measured: `(0.5, -1)` and `(-1, -1)` both read back as `SHAPE=5`, so the host `SHAPE` is a
/// many-to-one coarse classification. This function deliberately does not classify that way and
/// accepts exact table matches only.
#[test]
fn matching_stays_exact_rather_than_copying_the_hosts_coarse_classification() {
    assert_eq!(host_fade_preset_for_axes(0.5, -1.0), None);
    assert_eq!(host_fade_preset_for_axes(-1.0, -1.0), None);
}
