use super::*;

/// u <-> offset must be exact inverses, and the rate is taken as an absolute value (a negative
/// reverse rate does not change the coordinate domain).
#[test]
fn the_take_time_domain_round_trips() {
    for rate in [1.0, 0.5, 2.0, -1.5] {
        for offset in [0.0, 0.25, 3.5] {
            let u = offset_to_take_u(offset, rate);
            assert!((take_u_to_offset(u, rate) - offset).abs() < 1e-12);
        }
    }
    // An invalid rate counts as 1 instead of producing NaN/0.
    assert_eq!(offset_to_take_u(2.0, 0.0), 2.0);
    assert_eq!(offset_to_take_u(2.0, f64::NAN), 2.0);
}

/// Sampling interpolates between points and holds the end values outside the range (not 0).
#[test]
fn sampling_interpolates_and_holds_the_ends() {
    let points = [EnvelopePoint::new(1.0, 2.0), EnvelopePoint::new(3.0, 6.0)];
    assert_eq!(sample_envelope(&points, 0.5), 2.0, "首点之前 hold");
    assert_eq!(sample_envelope(&points, 2.0), 4.0);
    assert_eq!(sample_envelope(&points, 9.0), 6.0, "末点之后 hold");
    assert_eq!(sample_envelope(&[], 1.0), 0.0, "没有包络 = 不改音高");
}

/// An all-zero curve produces no breakpoints (host state untouched, no empty envelope).
#[test]
fn a_flat_default_curve_produces_no_points() {
    let offsets = vec![0.0_f32; 64];
    assert!(build_take_pitch_points(&offsets, 5.0, 1.0, 1.0).is_empty());
}

/// A flat non-zero curve compresses to exactly two endpoints in the u domain (0 and
/// length x rate).
#[test]
fn a_flat_non_zero_curve_becomes_two_endpoints_in_take_time() {
    let offsets = vec![2.0_f32; 32];
    let points = build_take_pitch_points(&offsets, 5.0, 1.0, 2.0);
    assert_eq!(points.len(), 2, "{points:?}");
    assert!((points[0].time - 0.0).abs() < 1e-12);
    assert!((points[1].time - 2.0).abs() < 1e-12, "u_end = 1.0s × 2.0");
    assert!((points[0].value - 2.0).abs() < 1e-9);
    assert!((points[1].value - 2.0).abs() < 1e-9);
}

/// A ramp keeps only its knees: far fewer points than frames, with correct first/last values.
#[test]
fn a_ramp_is_reduced_to_its_corners() {
    let offsets: Vec<f32> = (0..200).map(|index| index as f32 * 0.01).collect();
    let points = build_take_pitch_points(&offsets, 5.0, 1.0, 1.0);
    assert!(points.len() <= 3, "斜坡不该逐帧写点：{}", points.len());
    assert!((points[0].value - 0.0).abs() < 0.03);
    assert!((points[points.len() - 1].value - 1.99).abs() < 0.03);
}

// --- Breakpoint simplification (chord-slope window implementation) ---

/// Naive direct-evaluation reference: the same criterion point by point as the chord-slope
/// window version, but rescanning the intermediate samples from scratch for every candidate
/// (quadratic). It pins "linearization does not change semantics": the window version may
/// differ only by float rounding, and no curve may produce a different breakpoint sequence.
fn simplify_breakpoints_reference(
    samples: &[(f64, f64)],
    range_start: f64,
    range_end: f64,
    default_value: f64,
    tolerance: f64,
) -> Vec<(f64, f64)> {
    if samples.is_empty() || range_end <= range_start {
        return Vec::new();
    }
    if samples
        .iter()
        .all(|(_, value)| (value - default_value).abs() <= tolerance)
    {
        return Vec::new();
    }
    if samples.len() == 1 {
        let value = samples[0].1;
        let first = samples[0].0.clamp(range_start, range_end);
        return vec![(first, value), (range_end, value)];
    }
    {
        let (t0, v0) = samples[0];
        let (tn, vn) = samples[samples.len() - 1];
        let span = tn - t0;
        let slope = if span > 1e-12 { (vn - v0) / span } else { 0.0 };
        let mut flat = true;
        let mut linear = true;
        for (t, v) in samples.iter() {
            if (v - v0).abs() > tolerance {
                flat = false;
            }
            if (v - (v0 + slope * (t - t0))).abs() > tolerance {
                linear = false;
            }
            if !flat && !linear {
                break;
            }
        }
        if flat || linear {
            let first_t = t0.max(range_start);
            let last_t = range_end.max(first_t);
            return vec![
                (first_t, v0 + slope * (first_t - t0)),
                (last_t, v0 + slope * (last_t - t0)),
            ];
        }
    }
    let value_at = |t: f64| -> f64 {
        let index = samples.partition_point(|sample| sample.0 < t);
        if index == 0 {
            return samples[0].1;
        }
        if index >= samples.len() {
            return samples[samples.len() - 1].1;
        }
        let (t0, v0) = samples[index - 1];
        let (t1, v1) = samples[index];
        if (t1 - t0).abs() < 1e-12 {
            return v0;
        }
        let fraction = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
        v0 + (v1 - v0) * fraction
    };
    let line_fits = |a: usize, f: usize| -> bool {
        let (ta, va) = samples[a];
        let (tf, vf) = samples[f];
        let span = tf - ta;
        if span <= 1e-12 {
            return (vf - va).abs() <= tolerance;
        }
        let slope = (vf - va) / span;
        samples[a + 1..f]
            .iter()
            .all(|(t, v)| (v - (va + slope * (t - ta))).abs() <= tolerance)
    };
    let mut out: Vec<(f64, f64)> = Vec::new();
    let push_point = |t: f64, v: f64, out: &mut Vec<(f64, f64)>| {
        if let Some(last) = out.last_mut() {
            if (last.0 - t).abs() <= 1e-9 {
                last.1 = v;
                return;
            }
        }
        out.push((t, v));
    };
    let first_t = samples[0].0.max(range_start);
    push_point(first_t, value_at(first_t), &mut out);
    let mut anchor = 0usize;
    loop {
        let mut f = anchor + 1;
        let mut farthest = anchor + 1;
        while f < samples.len() {
            if line_fits(anchor, f) {
                farthest = f;
                f += 1;
            } else {
                break;
            }
        }
        let (t, v) = samples[farthest];
        push_point(t, v, &mut out);
        anchor = farthest;
        if anchor + 1 >= samples.len() {
            break;
        }
    }
    let end_v = value_at(range_end);
    if let Some(last) = out.last_mut() {
        if (last.1 - end_v).abs() <= tolerance {
            last.0 = range_end;
            last.1 = end_v;
        } else {
            push_point(range_end, end_v, &mut out);
        }
    } else {
        push_point(range_end, end_v, &mut out);
    }
    out
}

/// Deterministic pseudo-random sequence (no external dependency): varied polylines, identical
/// on every run.
fn noise_sequence(length: usize, seed: u64) -> Vec<f64> {
    let mut state = seed | 1;
    (0..length)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let unit = ((state >> 11) & ((1u64 << 53) - 1)) as f64 / (1u64 << 53) as f64;
            (unit - 0.5) * 2.0
        })
        .collect()
}

/// The window version must give the same breakpoint sequence as direct evaluation: random
/// polylines (various lengths/tolerances), a long line into a knee (the former quadratic
/// path), duplicate timestamps and time going backwards (malformed input).
#[test]
fn the_slope_window_simplifier_matches_direct_evaluation() {
    let cases: Vec<Vec<(f64, f64)>> = {
        let mut cases = Vec::new();
        // Random polylines: sweep length x seed x tolerance.
        for length in [2usize, 3, 8, 64, 257] {
            for seed in [1u64, 7, 12345, 0xDEADBEEF] {
                let noise = noise_sequence(length * 2, seed);
                let samples: Vec<(f64, f64)> = (0..length)
                    .map(|i| {
                        (
                            i as f64 * 0.005,
                            // Large values force knees.
                            noise[i * 2] * 8.0,
                        )
                    })
                    .collect();
                cases.push(samples);
                let gentle: Vec<(f64, f64)> = (0..length)
                    .map(|i| (i as f64 * 0.005, noise[i * 2 + 1] * 0.02))
                    .collect();
                cases.push(gentle);
            }
        }
        // A long straight segment into a knee (a glide into vibrato): the former quadratic path.
        let bent: Vec<(f64, f64)> = (0..4000usize)
            .map(|i| {
                let t = i as f64 * 0.005;
                let v = if t < 15.0 {
                    t / 15.0
                } else {
                    1.0 + (t - 15.0).sin() * 0.5
                };
                (t, v)
            })
            .collect();
        cases.push(bent);
        // Duplicate timestamps (malformed): one group with differing values, one with equal.
        cases.push(vec![
            (0.0, 1.0),
            (0.0, 1.0 + 0.02),
            (0.0, 2.0),
            (0.01, 3.0),
            (0.02, 0.5),
        ]);
        cases.push(vec![(0.0, 1.0), (0.0, 1.0), (0.005, 1.0), (0.01, 2.0)]);
        // Time going backwards (malformed).
        cases.push(vec![(0.02, 1.0), (0.01, 2.0), (0.005, 0.5), (0.03, 1.5)]);
        cases
    };
    for samples in &cases {
        for tolerance in [0.02, 0.005, 1e-4] {
            let windowed = simplify_breakpoints(samples, 0.0, 10.0, 0.0, tolerance);
            let reference = simplify_breakpoints_reference(samples, 0.0, 10.0, 0.0, tolerance);
            assert_eq!(
                windowed, reference,
                "容差 {tolerance} 下与直接求值不一致：{samples:?}"
            );
        }
    }
}

// --- Unvoiced frame filling ---

fn policy(fill: UnvoicedFill, max_bridge_frames: usize) -> UnvoicedFillPolicy {
    UnvoicedFillPolicy {
        frame_period_ms: 5.0,
        max_bridge_frames,
        max_bridge_span_semitones: MAX_BRIDGE_SPAN_SEMITONES,
        ramp_frames: 0,
        silence_peak: SILENCE_PEAK,
        fill,
    }
}

/// Use "name -> value" pairs as environment variables (the injected form of
/// `with_env_overrides`).
fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_string())
    }
}

/// `Zero` is the regression switch: the output must equal the input element by element (0s too).
#[test]
fn zero_policy_reproduces_the_input_verbatim() {
    let offsets = [12.0f32, 0.0, 0.0, 7.0];
    let voiced = [true, false, false, true];
    let energy = [1.0f32, 1.0, 1.0, 1.0];
    let out = fill_unvoiced_offsets(
        &offsets,
        &voiced,
        Some(&energy),
        &policy(UnvoicedFill::Zero, 1),
    );
    assert_eq!(out, offsets.to_vec());
}

/// All voiced: identity (filling is an identity transform, not "smoothing").
#[test]
fn an_all_voiced_curve_is_untouched() {
    let offsets = [0.0f32, 2.0, 0.0];
    let voiced = [true; 3];
    assert_eq!(
        fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6)),
        offsets.to_vec()
    );
}

/// All unvoiced: identity (no source to fill from, no inventing values).
#[test]
fn an_all_unvoiced_curve_is_untouched() {
    let offsets = [0.0f32, 1.0, 2.0];
    let voiced = [false; 3];
    assert_eq!(
        fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6)),
        offsets.to_vec()
    );
}

/// Segment start: only the right side has evidence, so hold the later value.
#[test]
fn a_leading_unvoiced_run_holds_the_first_voiced_value() {
    let offsets = [0.0f32, 0.0, 0.0, 5.0, 6.0];
    let voiced = [false, false, false, true, true];
    assert_eq!(
        fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6)),
        vec![5.0, 5.0, 5.0, 5.0, 6.0]
    );
}

/// Segment end: only the left side has evidence, so hold the earlier value.
#[test]
fn a_trailing_unvoiced_run_holds_the_last_voiced_value() {
    let offsets = [5.0f32, 6.0, 0.0, 0.0];
    let voiced = [true, true, false, false];
    assert_eq!(
        fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6)),
        vec![5.0, 6.0, 6.0, 6.0]
    );
}

/// A gap **exactly equal** to the threshold interpolates (the threshold is "<=", not "<").
#[test]
fn a_gap_exactly_at_the_threshold_is_interpolated() {
    let offsets = [2.0f32, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 2));
    assert!((out[1] - 7.0 / 3.0).abs() < 1e-6, "{out:?}");
    assert!((out[2] - 8.0 / 3.0).abs() < 1e-6, "{out:?}");
}

/// A gap one frame longer than the threshold follows the long-gap rule (hold).
#[test]
fn a_gap_one_frame_past_the_threshold_holds() {
    let offsets = [2.0f32, 0.0, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 2));
    assert_eq!(&out[1..4], &[2.0, 2.0, 2.0]);
}

/// Interpolation must not rewrite the voiced frames at both ends and is strictly monotonic
/// in between.
#[test]
fn interpolation_never_touches_the_bounding_frames() {
    let offsets = [2.0f32, 0.0, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 4));
    assert_eq!(out[0], 2.0, "左端点不动");
    assert_eq!(out[4], 3.0, "右端点不动");
    assert!(out[1] < out[2] && out[2] < out[3], "{out:?}");
    assert!(out[1] > 2.0 && out[3] < 3.0, "严格夹在两端之间：{out:?}");
}

/// Opposite signs at the two ends: hold, never invent intermediate values crossing 0.
#[test]
fn a_sign_flip_gap_holds_instead_of_crossing_zero() {
    let offsets = [12.0f32, 0.0, 0.0, -5.0];
    let voiced = [true, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6));
    assert_eq!(&out[1..3], &[12.0, 12.0], "{out:?}");
}

/// A difference above the span limit: hold (even for a short gap).
#[test]
fn a_large_span_gap_holds() {
    let offsets = [12.0f32, 0.0, 0.0, 7.0];
    let voiced = [true, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6));
    assert_eq!(&out[1..3], &[12.0, 12.0], "{out:?}");
}

/// A long **silent** gap interpolates: inaudible, but it removes the step landing on the next
/// phrase's onset.
#[test]
fn a_silent_long_gap_is_interpolated() {
    let offsets = [2.0f32, 0.0, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, false, true];
    let energy = [0.5f32, 0.0001, 0.0002, 0.0003, 0.5];
    let out = fill_unvoiced_offsets(
        &offsets,
        &voiced,
        Some(&energy),
        &policy(UnvoicedFill::Bridge, 1),
    );
    assert!((out[1] - 2.25).abs() < 1e-6, "{out:?}");
    assert!((out[2] - 2.5).abs() < 1e-6, "{out:?}");
    assert!((out[3] - 2.75).abs() < 1e-6, "{out:?}");
}

/// A long **audible** gap holds: interpolating would shift consonants to an intermediate pitch.
#[test]
fn a_loud_long_gap_holds() {
    let offsets = [2.0f32, 0.0, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, false, true];
    let energy = [0.5f32, 0.4, 0.0, 0.0, 0.5];
    let out = fill_unvoiced_offsets(
        &offsets,
        &voiced,
        Some(&energy),
        &policy(UnvoicedFill::Bridge, 1),
    );
    assert_eq!(&out[1..4], &[2.0, 2.0, 2.0], "{out:?}");
}

/// **Missing energy is not silence**: `None` must hold, never interpolate.
///
/// Easy to get wrong: "no level data" looks like "level is 0", which is below the silence
/// gate, so it is judged silent and interpolated. "Unknown" is silently turned into "certainly
/// silent", and a long gap that should hold starts inventing intermediate pitches.
#[test]
fn missing_energy_is_not_treated_as_silence() {
    let offsets = [2.0f32, 0.0, 0.0, 0.0, 3.0];
    let voiced = [true, false, false, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 1));
    assert_eq!(&out[1..4], &[2.0, 2.0, 2.0], "{out:?}");
    // A level table shorter than the window is also "unknown".
    let short = [0.0f32, 0.0];
    let out = fill_unvoiced_offsets(
        &offsets,
        &voiced,
        Some(&short),
        &policy(UnvoicedFill::Bridge, 1),
    );
    assert_eq!(
        &out[1..4],
        &[2.0, 2.0, 2.0],
        "短电平表不得被当成静音：{out:?}"
    );
}

/// **Voiced** frames the user deliberately drew as 0 must be kept as is: that is intent, not
/// "no pitch".
#[test]
fn a_user_zero_frame_is_never_filled() {
    let offsets = [3.0f32, 0.0, 0.0, 2.0];
    let voiced = [true, true, false, true];
    let out = fill_unvoiced_offsets(&offsets, &voiced, None, &policy(UnvoicedFill::Bridge, 6));
    assert_eq!(out[1], 0.0, "用户画的 0 被改写：{out:?}");
    assert!((out[2] - 1.0).abs() < 1e-6, "{out:?}");
    assert_eq!(out[3], 2.0);
}

/// `Dry`: a long audible gap holds **0**, matching the renderer's "no F0 but energy = dry".
#[test]
fn dry_policy_holds_zero_inside_a_long_audible_gap() {
    let offsets = [3.0f32, 0.0, 0.0, 0.0, 4.0];
    let voiced = [true, false, false, false, true];
    let energy = [0.5f32, 0.4, 0.4, 0.4, 0.5];
    let out = fill_unvoiced_offsets(
        &offsets,
        &voiced,
        Some(&energy),
        &policy(UnvoicedFill::Dry, 1),
    );
    assert_eq!(&out[1..4], &[0.0, 0.0, 0.0], "{out:?}");

    // With a ramp the tail climbs to the right value (`to` is the actual next voiced value).
    let mut ramped = policy(UnvoicedFill::Dry, 1);
    ramped.ramp_frames = 2;
    let out = fill_unvoiced_offsets(&offsets, &voiced, Some(&energy), &ramped);
    assert_eq!(out[1], 0.0, "{out:?}");
    assert!((out[2] - 2.0).abs() < 1e-6, "{out:?}");
    assert!((out[3] - 4.0).abs() < 1e-6, "{out:?}");
}

/// Ramp length only changes how long the transition is, not the breakpoint budget (linear
/// segments still compress to two endpoints).
#[test]
fn ramp_frames_does_not_change_the_point_count() {
    // frames 0..10 voiced 0; 10..30 unvoiced and audible (hold the earlier 0);
    // 30..40 voiced 12: a step. ramp=4 turns it into a 4-frame linear segment.
    let mut offsets = vec![0.0f32; 40];
    for slot in offsets.iter_mut().skip(30) {
        *slot = 12.0;
    }
    let mut voiced = vec![true; 40];
    for slot in voiced.iter_mut().take(30).skip(10) {
        *slot = false;
    }
    let energy = vec![0.4f32; 40];
    let count = |ramp: usize| {
        let mut tuned = policy(UnvoicedFill::Bridge, 1);
        tuned.ramp_frames = ramp;
        let filled = fill_unvoiced_offsets(&offsets, &voiced, Some(&energy), &tuned);
        build_take_pitch_points(&filled, 5.0, 0.2, 1.0).len()
    };
    assert_eq!(count(0), count(4), "线性斜坡不该增加断点");
}

/// The four constants can only be tuned by ear, so the environment A/B hook must really change
/// them.
#[test]
fn the_environment_can_switch_the_policy_and_its_thresholds() {
    let base = UnvoicedFillPolicy::for_frame_period(UnvoicedFill::Bridge, 5.0);
    assert_eq!(base.max_bridge_frames, 6, "30 ms ÷ 5 ms = 6 帧");
    let tuned = base.with_overrides_from(env(&[
        ("HIFISHIFTER_TAKE_PITCH_UNVOICED", "dry"),
        ("HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS", "120"),
        ("HIFISHIFTER_TAKE_PITCH_RAMP_FRAMES", "4"),
        ("HIFISHIFTER_TAKE_PITCH_SILENCE_PEAK", "0.01"),
    ]));
    assert_eq!(tuned.fill, UnvoicedFill::Dry);
    assert_eq!(tuned.max_bridge_frames, 24, "120 ms ÷ 5 ms = 24 帧");
    assert_eq!(tuned.ramp_frames, 4);
    assert!((tuned.silence_peak - 0.01).abs() < 1e-9);
    // 0 ms is valid: it disables interpolation (equivalent to pure hold).
    let off = base.with_overrides_from(env(&[("HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS", "0")]));
    assert_eq!(off.max_bridge_frames, 0);
}

/// Values that cannot be parsed **keep the original value**; no partial override.
#[test]
fn an_unparsable_override_keeps_the_default() {
    let base = UnvoicedFillPolicy::for_frame_period(UnvoicedFill::Bridge, 5.0);
    let tuned = base.with_overrides_from(env(&[
        ("HIFISHIFTER_TAKE_PITCH_MAX_BRIDGE_MS", "not-a-number"),
        ("HIFISHIFTER_TAKE_PITCH_RAMP_FRAMES", "-3"),
        ("HIFISHIFTER_TAKE_PITCH_SILENCE_PEAK", "NaN"),
        ("HIFISHIFTER_TAKE_PITCH_UNVOICED", "smooth-ish"),
    ]));
    assert_eq!(tuned.max_bridge_frames, base.max_bridge_frames);
    assert_eq!(tuned.ramp_frames, base.ramp_frames);
    assert_eq!(tuned.silence_peak, base.silence_peak);
    assert_eq!(tuned.fill, UnvoicedFill::Bridge, "非法档位回退默认");
}

/// Config stores names, so both directions must be inverses (else "store dry, read back
/// bridge").
#[test]
fn the_policy_names_round_trip_through_the_loose_parser() {
    for fill in [
        UnvoicedFill::Zero,
        UnvoicedFill::Hold,
        UnvoicedFill::Bridge,
        UnvoicedFill::Dry,
    ] {
        assert_eq!(UnvoicedFill::from_name(fill.as_name()), fill);
    }
    assert_eq!(UnvoicedFill::from_name("  DRY "), UnvoicedFill::Dry);
    assert_eq!(UnvoicedFill::from_name(""), UnvoicedFill::Bridge);
    assert_eq!(UnvoicedFill::from_name("bogus"), UnvoicedFill::Bridge);
}
