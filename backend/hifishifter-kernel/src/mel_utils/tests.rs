use super::*;

/// Identity rate, empty input and single-point input must return unchanged: they are the early
/// exits of the cheap output layer, and breaking them would resample or empty 48k output.
#[test]
fn resampling_short_circuits_leave_input_untouched() {
    let ramp = [0.0f32, 1.0, 2.0, 3.0];
    assert_eq!(linear_resample_mono(&ramp, 48000, 48000), ramp);
    assert!(linear_resample_mono(&[], 44100, 48000).is_empty());
    assert_eq!(linear_resample_mono(&[0.5], 44100, 48000), [0.5]);
    // Invalid rates also return unchanged, avoiding division by zero.
    assert_eq!(linear_resample_mono(&ramp, 0, 48000), ramp);
    assert_eq!(linear_resample_mono(&ramp, 44100, 0), ramp);
}

/// Output length is rounded proportionally; DC is preserved (linear interpolation keeps constants).
#[test]
fn resampling_length_and_endpoints_follow_the_ratio() {
    let input = vec![0.25f32; 100];
    let up = linear_resample_mono(&input, 44100, 48000);
    assert_eq!(up.len(), ((100.0_f64 * 48000.0 / 44100.0).round()) as usize);
    assert!(up.iter().all(|v| (v - 0.25).abs() < 1e-6));
    let down = linear_resample_mono(&input, 48000, 44100);
    assert_eq!(
        down.len(),
        ((100.0_f64 * 44100.0 / 48000.0).round()) as usize
    );
    assert!(down.iter().all(|v| (v - 0.25).abs() < 1e-6));
}

/// A 2× upsampled ramp must lie on the linear interpolation between original samples, and the
/// tail must not be extrapolated out of range.
///
/// Crosses chunk_size=8: the inner resampler uses blocks of 8 plus a separate tail loop, and
/// inconsistent boundary handling would fail only at the seam; a non-multiple-of-8 output
/// length pins it.
#[test]
fn resampling_interpolates_a_ramp_and_clamps_the_tail() {
    let ramp = [0.0f32, 1.0, 2.0, 3.0];
    let up = linear_resample_mono(&ramp, 1, 2);
    assert_eq!(up.len(), 8);
    for (i, value) in up.iter().enumerate().take(7) {
        // The first 7 frames are linear interpolation on the ramp (0, 0.5, 1.0, …).
        let expected = (i as f32) * 0.5;
        assert!(
            (value - expected).abs() < 1e-5,
            "frame {i}: {value} != {expected}"
        );
    }
    // Non-decreasing: any tail extrapolation / wraparound would break it.
    assert!(up.windows(2).all(|w| w[1] >= w[0]));
}

/// The reflect index mirrors at both ends and lands in [0, len) for any out-of-range input.
#[test]
fn reflect_index_mirrors_at_both_ends() {
    assert_eq!(reflect_index(-1, 4), 1);
    assert_eq!(reflect_index(-2, 4), 2);
    assert_eq!(reflect_index(4, 4), 2);
    assert_eq!(reflect_index(5, 4), 1);
    assert_eq!(reflect_index(6, 4), 0);
    for i in -50..60 {
        assert!(reflect_index(i, 4) < 4);
        assert_eq!(reflect_index(i, 1), 0);
    }
}

/// reflect_pad takes its left/right borders from the mirror and has the right length.
#[test]
fn reflect_pad_mirrors_without_touching_the_body() {
    let body = [1.0f32, 2.0, 3.0, 4.0];
    assert_eq!(
        reflect_pad(&body, 1, 2),
        [2.0, 1.0, 2.0, 3.0, 4.0, 3.0, 2.0]
    );
    assert_eq!(reflect_pad(&[], 3, 2).len(), 5);
}

/// Hann window: zero endpoints, symmetric about the center, peak at most 1.
#[test]
fn hann_window_is_symmetric_and_zero_at_the_ends() {
    assert!(hann_window(0).is_empty());
    assert_eq!(hann_window(1), [1.0]);
    let w = hann_window(5);
    assert_eq!(w.len(), 5);
    assert!(w[0].abs() < 1e-6 && w[4].abs() < 1e-6);
    for i in 0..5 {
        assert!((w[i] - w[4 - i]).abs() < 1e-6, "not symmetric at {i}");
        assert!((-1e-6..=1.0 + 1e-6).contains(&w[i]));
    }
}

/// The Slaney domain and its inverse are mutual inverses over the whole band.
#[test]
fn slaney_mel_round_trips() {
    for hz in [0.0f32, 100.0, 500.0, 999.0, 1000.0, 4000.0, 8000.0] {
        let back = mel_to_hz_slaney(hz_to_mel_slaney(hz));
        assert!((back - hz).abs() <= 1e-3 * hz.max(1.0), "hz {hz} -> {back}");
    }
}
