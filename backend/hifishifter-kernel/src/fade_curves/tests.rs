use super::*;

const SHAPES: [f64; 9] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 1.1, 5.1];

#[test]
fn endpoints_are_exact_for_all_shapes_and_dirs() {
    for &s in &SHAPES {
        for &d in &[-1.0, -0.35, 0.0, 0.35, 1.0] {
            for out in [false, true] {
                assert_eq!(
                    fade_gain_signed(s, d, out, 0.0),
                    if out { 1.0 } else { 0.0 },
                    "s={s} d={d} out={out}"
                );
                assert_eq!(
                    fade_gain_signed(s, d, out, 1.0),
                    if out { 0.0 } else { 1.0 },
                    "s={s} d={d} out={out}"
                );
            }
        }
    }
}

#[test]
fn gain_is_monotonic_in_t() {
    for &s in &SHAPES {
        for &d in &[-1.0, 0.0, 1.0] {
            for out in [false, true] {
                let prev = fade_gain_signed(s, d, out, 0.0);
                let mut p = prev;
                for step in 1..=200 {
                    let t = step as f64 / 200.0;
                    let g = fade_gain_signed(s, d, out, t);
                    if out {
                        assert!(g <= p + 1e-9, "out must be nonincreasing s={s} d={d} t={t}");
                    } else {
                        assert!(g >= p - 1e-9, "in must be nondecreasing s={s} d={d} t={t}");
                    }
                    p = g;
                }
            }
        }
    }
}

/// Bilingual (Rust/TS) consistency anchors: changing a formula or constant must be synced with
/// the golden cases of `reaperFade.test.ts` (the same set of values).
#[test]
fn golden_values_match_typescript_anchor_set() {
    // (shape, out, dir, t, expected)
    let cases: Vec<(f64, bool, f64, f64, f64)> = vec![
        (1.0, false, 0.0, 0.25, 0.5358867312681466),
        (1.0, false, 0.33, 0.25, 0.25),
        (1.0, true, -0.33, 0.75, 0.25),
        (2.0, false, 1.0, 0.25, 0.011841535675862483),
        (2.0, false, 0.0, 0.25, 0.25),
        (3.0, false, -1.0, 0.25, 0.8705505632961241),
        (4.0, false, 1.0, 0.25, 1.52587890625e-05),
        (0.0, false, -1.0, 0.25, 0.7690081847607293),
        (0.0, false, 0.0, 0.37, 0.37),
        (5.0, false, 0.0, 0.25, 0.08188949557659113),
        (5.0, false, 1.0, 0.25, 0.010876844847775608),
        (6.0, false, 0.0, 0.25, 0.0004570383912248629),
        (6.0, false, 0.0, 0.50, 0.5),
        (1.1, false, 0.0, 0.25, 0.14644660940672624),
    ];
    for (shape, out, dir, t, expected) in cases {
        let got = fade_gain_signed(shape, dir, out, t);
        assert!(
            (got - expected).abs() < 1e-9,
            "golden mismatch shape={shape} out={out} dir={dir} t={t}: got {} want {}",
            got,
            expected
        );
    }
}

#[test]
fn lut_matches_direct_evaluation_in_and_out() {
    for out in [false, true] {
        let table = global_fade_lut(3.0, 0.35, out);
        for step in 0..=100 {
            let idx = FADE_LUT_SIZE as f64 * step as f64 / 100.0;
            let want = fade_gain_signed(3.0, 0.35, out, idx / FADE_LUT_SIZE as f64) as f32;
            let got = sample_fade_lut(&table, idx);
            assert!((got - want).abs() < 5e-3, "idx={idx} out={out}");
        }
    }
}

/// The landing window is continuous across the joint (C0; zero derivative is guaranteed by the
/// window definition; this checks that the first-order sampling step does not jump at the joint).
#[test]
fn landing_window_is_continuous_at_junctions() {
    let eps = 1e-9;
    for &s in &SHAPES {
        for &d in &[-1.0, 0.0, 1.0] {
            let lo = 1.0 - FADE_LANDING_FRAC;
            let g_lo_m = fade_gain_signed(s, d, true, lo - eps);
            let g_lo_p = fade_gain_signed(s, d, true, lo + eps);
            assert!((g_lo_m - g_lo_p).abs() < 1e-6, "out junction s={s} d={d}");
            let g_hi_m = fade_gain_signed(s, d, false, FADE_LANDING_FRAC - eps);
            let g_hi_p = fade_gain_signed(s, d, false, FADE_LANDING_FRAC + eps);
            assert!((g_hi_m - g_hi_p).abs() < 1e-6, "in junction s={s} d={d}");
        }
    }
}

/// Per-frame sampling after endpoint locking (fade-out uses (k+1)/N progress, fade-in symmetric)
/// must: 1. land exactly on 0 at the last frame (fade-out) / first frame (fade-in); 2. keep the
/// per-frame step of the whole gain sequence bounded, leaving no audible single-frame step even in
/// the worst slow-then-fast case (e down to ~0.04).
#[test]
fn per_frame_gain_step_is_click_safe_for_slow_start_fade_outs() {
    // (shape, dir) such that fade-out u = -dir < 0 -> e < 1 (steep end).
    let worst_cases: &[(f64, f64)] = &[(1.0, 1.0), (1.0, 0.6), (3.0, 1.0), (3.0, 0.35)];
    for &(shape, dir) in worst_cases {
        for &frames in &[480usize, 2048, 48000] {
            let table = global_fade_lut(shape, dir, true);
            let mut prev = 1.0f32;
            let mut max_step = 0.0f32;
            for frame in 0..frames {
                // Endpoint-locked convention: the last frame's progress is exactly 1 (as in
                // mix.rs/mixdown.rs).
                let consumed = (frame + 1) as f64 / frames as f64;
                let g = sample_fade_lut(&table, consumed * FADE_LUT_SIZE as f64);
                assert!(
                        g <= prev + 1e-6,
                        "fade-out must stay monotonically decreasing s={shape} d={dir} N={frames} frame={frame}"
                    );
                max_step = max_step.max(prev - g);
                prev = g;
            }
            assert_eq!(
                prev, 0.0,
                "last frame must be exactly silent s={shape} d={dir}"
            );
            assert!(
                    max_step < 0.025,
                    "per-frame gain step too large (click risk) s={shape} d={dir} N={frames}: {max_step}"
                );
        }
    }
}

#[test]
fn per_frame_gain_step_is_click_safe_for_fast_start_fade_ins() {
    // Fade-in u = dir < 0 -> e < 1 (steep start), symmetric to the fade-out problem.
    let worst_cases: &[(f64, f64)] = &[(1.0, -1.0), (1.0, -0.6), (3.0, -1.0), (3.0, -0.35)];
    for &(shape, dir) in worst_cases {
        for &frames in &[480usize, 2048, 48000] {
            let table = global_fade_lut(shape, dir, false);
            let mut prev = 0.0f32;
            let mut max_step = 0.0f32;
            for frame in 0..frames {
                let consumed = (frame + 1) as f64 / frames as f64;
                let g = sample_fade_lut(&table, consumed * FADE_LUT_SIZE as f64);
                assert!(
                        g >= prev - 1e-6,
                        "fade-in must stay monotonically increasing s={shape} d={dir} N={frames} frame={frame}"
                    );
                max_step = max_step.max(g - prev);
                prev = g;
            }
            assert!(
                    max_step < 0.025,
                    "per-frame gain step too large (click risk) s={shape} d={dir} N={frames}: {max_step}"
                );
        }
    }
}

/// The host two-axis evaluator must be continuous: the old frontend switched curves at the
/// measured table coordinates and one ulp off took a blended branch, so moving curvature by 0.05
/// jumped half of full scale. Scans both axes on a fine grid and asserts a bounded gain
/// difference between neighboring samples.
#[test]
fn axes_gain_is_continuous_in_both_axes() {
    const STEPS: usize = 400;
    const LIMIT: f64 = 0.05;
    for out in [false, true] {
        for s in [-1.0, -0.5, 0.0, 0.25, 0.5, 1.0] {
            let mut prev = fade_gain_axes(-1.0, s, out, 0.5);
            for i in 1..=STEPS {
                let c = -1.0 + (2.0 * i as f64) / STEPS as f64;
                let g = fade_gain_axes(c, s, out, 0.5);
                assert!(
                    (g - prev).abs() < LIMIT,
                    "curvature jump out={out} s={s} c={c}: {} -> {}",
                    prev,
                    g
                );
                prev = g;
            }
        }
        for c in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            let mut prev = fade_gain_axes(c, -1.0, out, 0.5);
            for i in 1..=STEPS {
                let sv = -1.0 + (2.0 * i as f64) / STEPS as f64;
                let g = fade_gain_axes(c, sv, out, 0.5);
                assert!(
                    (g - prev).abs() < LIMIT,
                    "S jump out={out} c={c} s={sv}: {} -> {}",
                    prev,
                    g
                );
                prev = g;
            }
        }
    }
}

/// At the seven measured preset coordinates the two-axis evaluator must equal each preset curve
/// point for point (the frontend `hostFadeDisplay.test.ts` pins the same equalities).
#[test]
fn axes_reproduce_every_measured_preset_exactly() {
    for (index, (curvature, s)) in crate::fade_axes::HOST_FADE_PRESET_AXES.iter().enumerate() {
        let (curvature, s) = (*curvature, *s);
        for out in [false, true] {
            let dir = if out {
                crate::fade_axes::host_fade_default_dir(index as f64, true)
            } else {
                crate::fade_axes::host_fade_default_dir(index as f64, false)
            };
            for i in 0..=20 {
                let t = i as f64 / 20.0;
                assert_eq!(
                    fade_gain_axes(curvature, s, out, t),
                    fade_gain_signed(index as f64, dir, out, t),
                    "preset {index} out={out} t={t}"
                );
            }
        }
    }
}

/// The two axes are orthogonal: S enters only the S family, curvature only the power family;
/// `(c, S)` is not equivalent to `(c + S, 0)`.
#[test]
fn axes_stay_orthogonal_instead_of_being_summed() {
    for (c, s) in [(0.0, 0.5), (0.5, 0.5), (-0.5, 0.5)] {
        let both = fade_gain_axes(c, s, false, 0.5);
        let summed = fade_gain_axes(c + s, 0.0, false, 0.5);
        assert!(
            (both - summed).abs() > 1e-3,
            "(c={c}, S={s}) must not equal (c+S, 0): both={both} summed={summed}"
        );
    }
    // At S = 0 it is a pure power family: the result does not depend on the sign of S.
    for c in [-1.0, -0.5, 0.25, 1.0] {
        assert_eq!(
            fade_gain_axes(c, 0.0, false, 0.4),
            fade_gain_axes(c, -0.0, false, 0.4)
        );
    }
}

/// Golden values: the same sample points as the frontend `hostFadeDisplay.test.ts`; change here
/// only together with the frontend.
#[test]
fn axes_golden_values_match_the_frontend() {
    // The linear preset ((0, 0)) is the identity.
    assert_eq!(fade_gain_axes(0.0, 0.0, false, 0.5), 0.5);
    // Mild convex (c = 0.5, S = 0) has exponent 0.45.
    assert!((fade_gain_axes(0.5, 0.0, false, 0.5) - 0.5_f64.powf(0.45)).abs() < 1e-12);
    // Sharp S (c = 0, S = 1) is still 0.5 at the midpoint (the S family is symmetric).
    assert!((fade_gain_axes(0.0, 1.0, false, 0.5) - 0.5).abs() < 1e-12);
    // Exact endpoints.
    for out in [false, true] {
        assert_eq!(
            fade_gain_axes(0.3, 0.7, out, 0.0),
            if out { 1.0 } else { 0.0 }
        );
        assert_eq!(
            fade_gain_axes(0.3, 0.7, out, 1.0),
            if out { 0.0 } else { 1.0 }
        );
    }
    // Bounded over the whole domain.
    for c in [-1.0, -0.5, 0.0, 0.5, 1.0] {
        for s in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            for i in 0..=20 {
                let g = fade_gain_axes(c, s, false, i as f64 / 20.0);
                assert!((0.0..=1.0).contains(&g), "c={c} s={s} g={g}");
            }
        }
    }
}

/// The supported shape domain must match `resolve_shape`'s accepted domain exactly: whatever it
/// accepts is supported, and whatever it silently degrades to linear is rejected (otherwise
/// "saves fine, reads back changed").
#[test]
fn supported_shapes_match_the_curve_families() {
    let supported = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 1.1, 1.9, 5.1, 6.5, 6.999];
    for shape in supported {
        assert!(
            is_supported_fade_shape(shape),
            "shape {shape} should be supported"
        );
        assert!(
            !matches!(resolve_shape(shape), ShapeSpec::LinearPower),
            "shape {shape} silently degrades to linear"
        );
    }
    let rejected = [-0.1, 0.5, 2.5, 3.7, 4.2, 7.0, 8.0, f64::NAN, f64::INFINITY];
    for shape in rejected {
        assert!(
            !is_supported_fade_shape(shape),
            "shape {shape} must be rejected (it degrades to linear)"
        );
    }
}

/// Endpoint contract of `ClipFade::gain_at`, pinned on the single implementation: the first frame
/// samples at the 1/N frame centre (no hard zero); gain is 1 between the intervals; the last frame
/// is endpoint-locked to exactly 0 (the last fade-out LUT value is 0; production always builds
/// the LUT when `frames > 0`, and `None` is only a degenerate guard); the caller guarantees
/// `local < clip_total_frames`.
#[test]
fn clip_fade_gain_endpoints_match_the_documented_contract() {
    // 4 fade-in frames + 4 fade-out frames (interval start 6), clip total 10 frames, real LUT
    // (linear shape).
    let fade_in = build_fade_lut(0.0, 0.0, false);
    let fade_out = build_fade_lut(0.0, 0.0, true);
    let fade = ClipFade {
        fade_in_frames: 4,
        fade_in_lut: Some(&fade_in),
        fade_zone_start: 6,
        fade_out_frames: 4,
        fade_out_lut: Some(&fade_out),
        clip_total_frames: 10,
    };
    let g = |local: u64| fade.gain_at(local);
    assert!(
        g(0) < 1.0 && g(0) > 0.0,
        "first frame is frame-centered, not hard-zeroed"
    );
    assert!(
        (g(3) - 1.0).abs() < 1e-6,
        "last fade-in frame reaches full gain"
    );
    assert!((g(5) - 1.0).abs() < 1e-6, "between the two zones");
    assert!(
        g(6) < 1.0 && g(6) > 0.0,
        "fade-out starts just below full gain"
    );
    assert!(
        g(9).abs() < 1e-6,
        "last frame is endpoint-locked to exactly 0"
    );
}

/// Generates the cross-language golden vectors: `tests/fixtures/fade-gain-golden.json` is written
/// by this function and the frontend `reaperFade.golden.test.ts` compares the TS mirror formula
/// against the same file, binding both implementations to one piece of mechanical evidence. Run
/// manually (via the `cargo test` command for `regenerate_fade_gain_golden` with `--ignored`):
/// `cargo test -p hifishifter-kernel --lib regenerate_fade_gain_golden -- --ignored --nocapture`
#[test]
#[ignore = "generator: writes the committed fixture"]
fn regenerate_fade_gain_golden() {
    let mut entries_signed = Vec::new();
    for shape_int in 0..=6i64 {
        let shape = shape_int as f64;
        for dir in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            for mode_out in [false, true] {
                for step in 0..=10u32 {
                    let t = f64::from(step) / 10.0;
                    entries_signed.push(serde_json::json!({
                        "shape": shape, "dir": dir,
                        "modeOut": mode_out, "t": t,
                        "gain": fade_gain_signed(shape, dir, mode_out, t),
                        "shapeInt": shape_int,
                    }));
                }
            }
        }
    }
    let mut entries_axes = Vec::new();
    for curvature in [-1.0, -0.5, 0.0, 0.5, 1.0] {
        for s in [-1.0, -0.5, 0.0, 0.5, 1.0] {
            for mode_out in [false, true] {
                for step in 0..=10u32 {
                    let t = f64::from(step) / 10.0;
                    entries_axes.push(serde_json::json!({
                        "curvature": curvature, "s": s,
                        "modeOut": mode_out, "t": t,
                        "gain": fade_gain_axes(curvature, s, mode_out, t),
                    }));
                }
            }
        }
    }
    // 12 decimals suffice to pin f64 comparison (1e-12 tolerance) and halve the file size.
    let round = |v: serde_json::Value| -> serde_json::Value {
        match v {
            serde_json::Value::Object(map) => {
                let mut out = serde_json::Map::new();
                for (key, value) in map {
                    if key == "gain" {
                        let g = value.as_f64().unwrap();
                        out.insert(key, serde_json::json!((g * 1e12).round() / 1e12));
                    } else {
                        out.insert(key, value);
                    }
                }
                serde_json::Value::Object(out)
            }
            other => other,
        }
    };
    let entries_signed = entries_signed.into_iter().map(&round).collect::<Vec<_>>();
    let entries_axes = entries_axes.into_iter().map(round).collect::<Vec<_>>();
    let doc = serde_json::json!({
        "comment": "Golden vectors from hifishifter-kernel fade_curves (fade_gain_signed / fade_gain_axes). Regenerate with: cargo test -p hifishifter-kernel --lib regenerate_fade_gain_golden -- --ignored --nocapture. The frontend reaperFade.golden.test.ts asserts its TS mirror against this file.",
        "signed": entries_signed,
        "axes": entries_axes,
    });
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/fade-gain-golden.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    println!("wrote {}", path.display());
}

/// Regular gate: the golden vectors must match the current implementation (a stale vector means
/// the implementation changed; regenerate deliberately and sync the frontend test).
#[test]
fn fade_gain_matches_the_committed_golden_vectors() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/fade-gain-golden.json");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    for entry in doc["signed"].as_array().unwrap() {
        let gain = fade_gain_signed(
            entry["shape"].as_f64().unwrap(),
            entry["dir"].as_f64().unwrap(),
            entry["modeOut"].as_bool().unwrap(),
            entry["t"].as_f64().unwrap(),
        );
        assert!(
            (gain - entry["gain"].as_f64().unwrap()).abs() < 1e-12,
            "signed vector drifted: {entry}"
        );
    }
    for entry in doc["axes"].as_array().unwrap() {
        let gain = fade_gain_axes(
            entry["curvature"].as_f64().unwrap(),
            entry["s"].as_f64().unwrap(),
            entry["modeOut"].as_bool().unwrap(),
            entry["t"].as_f64().unwrap(),
        );
        assert!(
            (gain - entry["gain"].as_f64().unwrap()).abs() < 1e-12,
            "axes vector drifted: {entry}"
        );
    }
}
