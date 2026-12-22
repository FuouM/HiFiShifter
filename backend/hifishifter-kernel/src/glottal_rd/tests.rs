use super::*;

/// The LF spectrum must be finite and positive at several (rd, f0, freq) points.
#[test]
fn lf_spectrum_is_finite_and_positive() {
    for &rd in &[0.1f64, 0.5, 1.0, 2.0, 2.9] {
        for &f0 in &[80.0f64, 220.0, 500.0] {
            let freq: Vec<f64> = (1..=20).map(|k| k as f64 * f0).collect();
            let s = LfModel::spectrum(LfModel::from_rd(rd, 1.0 / f0, 1.0), &freq);
            assert_eq!(s.len(), freq.len());
            for (i, &v) in s.iter().enumerate() {
                assert!(
                    v.is_finite() && v >= 0.0,
                    "rd={rd} f0={f0} harmonic {} gave {v}",
                    i + 1
                );
            }
        }
    }
}

/// `TenseRd`: +100 halves, -100 doubles, clamped to [0.02, 3.0].
#[test]
fn tense_rd_halves_and_doubles() {
    assert!((GlottalRd::tense_rd(1.0, 100.0) - 0.5).abs() < 1e-12);
    assert!((GlottalRd::tense_rd(1.0, -100.0) - 2.0).abs() < 1e-12);
    assert!((GlottalRd::tense_rd(1.0, 0.0) - 1.0).abs() < 1e-12);
    // Clamping
    assert!((GlottalRd::tense_rd(2.0, 100.0) - 1.0).abs() < 1e-12);
    assert_eq!(GlottalRd::tense_rd(0.001, 100.0), GlottalRd::MIN_RD);
    assert_eq!(GlottalRd::tense_rd(100.0, -100.0), GlottalRd::MAX_RD);
}

/// No-renormalization contract: the first-harmonic gain stays 1 under any Rd change.
///
/// Tension leaves perceived loudness unchanged because of this; scaling the first harmonic
/// too would make loudness drift when tension is adjusted.
#[test]
fn gains_keep_first_harmonic_at_unity() {
    for &(rd, rd2) in &[(1.0f64, 0.5f64), (1.0, 2.0), (0.5, 1.5), (2.5, 0.3)] {
        let g = GlottalRd::gains(rd, rd2, 220.0, 40);
        assert!(
            (g[0] - 1.0).abs() < 1e-9,
            "first harmonic must stay 1.0 for rd={rd}->{rd2}, got {}",
            g[0]
        );
    }
}

/// With positive tension (Rd decreases) higher harmonics must be boosted (brighter); with
/// negative tension they are attenuated. This is the direction contract of tension.
#[test]
fn positive_tension_boosts_upper_harmonics() {
    let up = GlottalRd::gains(1.0, GlottalRd::tense_rd(1.0, 100.0), 220.0, 40);
    assert!(
        up[9] > 1.0,
        "tension +100 must boost harmonic 10, got {}",
        up[9]
    );
    let down = GlottalRd::gains(1.0, GlottalRd::tense_rd(1.0, -100.0), 220.0, 40);
    assert!(
        down[9] < 1.0,
        "tension -100 must attenuate harmonic 10, got {}",
        down[9]
    );
}

/// `Fit` must recover Rd from harmonic amplitudes generated with a known Rd.
#[test]
fn fit_recovers_known_rd() {
    let f0 = 220.0;
    for &rd in &[0.4f64, 1.0, 1.8, 2.6] {
        let shape = GlottalRd::flow_shape(rd, f0, 40);
        // Build the observed amplitudes after lip radiation.
        let amps: Vec<f64> = shape
            .iter()
            .enumerate()
            .map(|(k, &v)| v * GlottalRd::lip_gain((k + 1) as f64 * f0))
            .collect();
        let fitted = GlottalRd::fit(&amps, f0);
        assert!(
            (fitted - rd).abs() < 0.35,
            "fit({rd}) returned {fitted} (tolerance 0.35)"
        );
    }
}

/// With too few harmonics `Fit` returns the neutral 1.0, not a panic or absurd value.
#[test]
fn fit_with_too_few_harmonics_is_neutral() {
    assert_eq!(GlottalRd::fit(&[], 220.0), 1.0);
    assert_eq!(GlottalRd::fit(&[1.0], 220.0), 1.0);
    assert_eq!(GlottalRd::fit(&[1.0, 0.5], 0.0), 1.0);
}

/// `Smooth`: unvoiced frames are filled from neighboring voiced ones; none voiced → 1.0.
#[test]
fn smooth_fills_unvoiced_frames() {
    let rd = vec![0.5, 0.0, 0.0, 2.0];
    let voiced = vec![true, false, false, true];
    let out = GlottalRd::smooth(&rd, &voiced, 1);
    assert!((out[0] - 0.5).abs() < 1e-9);
    assert!((out[3] - 2.0).abs() < 1e-9);
    // The two middle frames are linearly interpolated.
    assert!((out[1] - 1.0).abs() < 1e-6, "got {}", out[1]);
    assert!((out[2] - 1.5).abs() < 1e-6, "got {}", out[2]);

    let none_voiced = vec![false; 4];
    let out = GlottalRd::smooth(&rd, &none_voiced, 3);
    assert!(out.iter().all(|&v| (v - 1.0).abs() < 1e-12));
}

/// The moving-average window must actually smooth out frame-to-frame jitter.
#[test]
fn smooth_window_reduces_jitter() {
    let rd: Vec<f64> = (0..64)
        .map(|i| if i % 2 == 0 { 0.5 } else { 2.5 })
        .collect();
    let voiced = vec![true; 64];
    let out = GlottalRd::smooth(&rd, &voiced, 9);
    let min = out.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = out.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    assert!(
        max - min < 1.5,
        "smoothing did not reduce jitter: range {min}..{max}"
    );
}

/// `GainAt`: 1 below the first harmonic; log-linear between harmonics; last value above.
#[test]
fn gain_at_interpolates_between_harmonics() {
    let gains = vec![1.0, 2.0, 4.0, 8.0];
    let f0 = 100.0;
    // Always 1 below the first harmonic
    assert!((GlottalRd::gain_at(&gains, f0, 50.0) - 1.0).abs() < 1e-12);
    // Exactly on a harmonic
    assert!((GlottalRd::gain_at(&gains, f0, 200.0) - 2.0).abs() < 1e-9);
    // Between harmonics: log midpoint of 1→2 = sqrt(2)
    let mid = GlottalRd::gain_at(&gains, f0, 150.0);
    assert!((mid - 2.0f64.sqrt()).abs() < 1e-9, "got {mid}");
    // Last value above the last harmonic
    assert!((GlottalRd::gain_at(&gains, f0, 100_000.0) - 8.0).abs() < 1e-12);
    // Empty / invalid input → 1
    assert!((GlottalRd::gain_at(&[], f0, 200.0) - 1.0).abs() < 1e-12);
    assert!((GlottalRd::gain_at(&gains, 0.0, 200.0) - 1.0).abs() < 1e-12);
}

/// Lip-radiation gain rises monotonically with frequency.
#[test]
fn lip_gain_is_monotonic_increasing() {
    let mut prev = 0.0;
    for hz in [50.0f64, 200.0, 1000.0, 4000.0, 8000.0] {
        let g = GlottalRd::lip_gain(hz);
        assert!(g > prev, "lip_gain not increasing at {hz}: {g} <= {prev}");
        assert!(g.is_finite() && g > 0.0);
        prev = g;
    }
}
