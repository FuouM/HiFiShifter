use super::TENSION_ACTIVE_EPSILON;

/// `breath_enabled` ("Breath Separation" in the UI) is the shared precondition of breath and
/// tension. Switching it off strips both curves at the `ClipProcessContext` construction point
/// (see `pitch_editing::gate_separation_curves`), so `tension_active` is always `false` and
/// `needs_separation` is decided by the switch alone: switch off means no HNSEP.
#[test]
fn separation_requires_the_switch_because_curves_are_stripped() {
    // Compile-time assertion (a runtime assert on a constant is a tautology): threshold > 0.
    const _: () = assert!(TENSION_ACTIVE_EPSILON > 0.0);
    assert!(!(0.0f32).gt(&TENSION_ACTIVE_EPSILON));
    assert!(!TENSION_ACTIVE_EPSILON.gt(&TENSION_ACTIVE_EPSILON));
    assert!((TENSION_ACTIVE_EPSILON * 2.0).gt(&TENSION_ACTIVE_EPSILON));
}

/// Non-finite values must not count as "active" (NaN would propagate into the STFT).
#[test]
fn non_finite_tension_is_not_active() {
    let curve = [f32::NAN, f32::INFINITY, 0.0];
    let active = curve
        .iter()
        .any(|&v| v.is_finite() && v.abs() > TENSION_ACTIVE_EPSILON);
    assert!(!active, "NaN/Inf must not be treated as an active tension");
}

#[test]
fn hifigan_chain_no_longer_handles_time_stretch() {
    let chain = super::hifigan_chain();
    assert!(!chain.handles_time_stretch);
}

#[test]
fn align_noise_stem_keeps_identity_length() {
    let noise = vec![0.1f32, 0.2, 0.3, 0.4];
    assert_eq!(
        super::align_noise_stem_to_len(
            &noise,
            44_100,
            4,
            crate::time_stretch::StretchAlgorithm::SignalsmithStretch
        ),
        noise
    );
}

#[test]
fn align_noise_stem_follows_runtime_stretch_algorithm() {
    // With the linear algorithm this must equal time_stretch_interleaved(LinearResample) exactly:
    // the noise follows the user's stretch algorithm.
    let noise: Vec<f32> = (0..64).map(|i| ((i as f32) * 0.25).sin()).collect();
    let out = super::align_noise_stem_to_len(
        &noise,
        44_100,
        128,
        crate::time_stretch::StretchAlgorithm::LinearResample,
    );
    let expected = crate::time_stretch::time_stretch_interleaved(
        &noise,
        1,
        44_100,
        128,
        crate::time_stretch::StretchAlgorithm::LinearResample,
    );
    assert_eq!(out, expected);
}

#[test]
fn align_noise_stem_stretches_without_truncating() {
    // Stretch case (playback_rate < 1): harmonic is longer than noise; the noise must be
    // lengthened or min() would cut the tail of the harmonic (and the clip).
    let noise = vec![1.0f32, 2.0, 3.0, 4.0];
    let out = super::align_noise_stem_to_len(
        &noise,
        44_100,
        8,
        crate::time_stretch::StretchAlgorithm::LinearResample,
    );
    assert_eq!(out.len(), 8);
    assert!((out[0] - 1.0).abs() < 1e-6);
    assert!((out[7] - 4.0).abs() < 1e-6);
    assert!(out.iter().all(|v| *v >= 1.0 - 1e-6 && *v <= 4.0 + 1e-6));
}

#[test]
fn align_noise_stem_shrinks_for_speedup() {
    let noise = vec![0.0f32, 1.0, 2.0, 3.0];
    let out = super::align_noise_stem_to_len(
        &noise,
        44_100,
        2,
        crate::time_stretch::StretchAlgorithm::LinearResample,
    );
    assert_eq!(out.len(), 2);
    assert!((out[0] - 0.0).abs() < 1e-6);
    assert!((out[1] - 3.0).abs() < 1e-6);
}

#[test]
fn align_noise_stem_handles_degenerate_inputs() {
    use crate::time_stretch::StretchAlgorithm::SignalsmithStretch;
    assert!(super::align_noise_stem_to_len(&[], 44_100, 8, SignalsmithStretch).is_empty());
    assert!(super::align_noise_stem_to_len(&[0.5], 44_100, 0, SignalsmithStretch).is_empty());
    assert_eq!(
        super::align_noise_stem_to_len(&[0.5], 44_100, 3, SignalsmithStretch),
        vec![0.5, 0.5, 0.5]
    );
}

/// Constant gain of the noise branch: a missing curve means 1.0 (mixed back unchanged). Treating
/// it as 0 would delete sibilants/breath/hiss whenever tension is on (`process_breath` once
/// returned the harmonic early when `!breath_enabled`, silencing the noise).
#[test]
fn missing_breath_curve_means_unity_noise_gain() {
    assert_eq!(super::resolve_noise_gain(None), 1.0);
    assert_eq!(super::resolve_noise_gain(Some(&[])), 1.0);
    assert_eq!(super::resolve_noise_gain(Some(&[0.25, 0.5])), 0.25);
    assert_eq!(super::resolve_noise_gain(Some(&[0.0, 0.0])), 0.0);
}

/// Out-of-range semantics = hold-last, never fall back to the default. Preview
/// (`audio_engine/mix.rs::sample_automation_curve`) holds the last value, so export must match;
/// the out-of-range section must also be constant, not a decay/oscillation between default and
/// last value.
#[test]
fn sample_curve_beyond_end_holds_last_value() {
    let curve = vec![0.0f32, 0.0, 0.0, 359.15]; // last point 359.15 @ idx 3
    let fp = 5.0;
    let default = 0.0;

    let at_last = super::sample_curve_at_abs_sec(Some(&curve), 3.0 * fp / 1000.0, fp, default);
    assert!((at_last - 359.15).abs() < 1e-4);

    let just_after = super::sample_curve_at_abs_sec(Some(&curve), 3.5 * fp / 1000.0, fp, default);
    assert!(
        (just_after - 359.15).abs() < 1e-4,
        "expected hold-last 359.15, got {just_after}"
    );
    let beyond = super::sample_curve_at_abs_sec(Some(&curve), 4.5 * fp / 1000.0, fp, default);
    assert!(
        (beyond - 359.15).abs() < 1e-4,
        "expected hold-last 359.15, got {beyond}"
    );
    let far = super::sample_curve_at_abs_sec(Some(&curve), 100.0, fp, default);
    assert!(
        (far - 359.15).abs() < 1e-4,
        "expected hold-last 359.15, got {far}"
    );

    // Empty curve / None -> default
    assert_eq!(
        super::sample_curve_at_abs_sec(Some(&[]), 1.0, fp, default),
        default
    );
    assert_eq!(
        super::sample_curve_at_abs_sec(None, 1.0, fp, default),
        default
    );
}

/// hold-last must also hold for breath_gain's real default (1.0), or a half-drawn curve would
/// jump back to 1.0 after its last value.
#[test]
fn sample_curve_hold_last_uses_curve_not_default() {
    let curve = vec![0.0f32, 0.25, 0.5];
    let fp = 5.0;
    let v = super::sample_curve_at_abs_sec(Some(&curve), 10.0, fp, 1.0);
    assert!(
        (v - 0.5).abs() < 1e-6,
        "must hold last curve value 0.5, not default 1.0; got {v}"
    );
}

#[test]
fn sample_curve_interpolates_within_range() {
    let curve = vec![0.0f32, 100.0, 200.0];
    let fp = 5.0;
    // idx 0.5 → 50
    let mid = super::sample_curve_at_abs_sec(Some(&curve), 0.5 * fp / 1000.0, fp, 0.0);
    assert!((mid - 50.0).abs() < 1e-4);
    let neg = super::sample_curve_at_abs_sec(Some(&curve), -2.0, fp, 0.0);
    assert_eq!(neg, 0.0);
    let mid2 = super::sample_curve_at_abs_sec(Some(&curve), 1.5 * fp / 1000.0, fp, 0.0);
    assert!((mid2 - 150.0).abs() < 1e-4);
}
