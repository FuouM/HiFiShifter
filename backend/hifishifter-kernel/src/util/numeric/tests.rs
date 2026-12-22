use super::*;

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

/// Cache keys: infinite input is the only place the plain and saturating quantizers differ.
#[test]
fn quantizers_differ_only_for_infinite_input() {
    for x in [0.0, 1.2345, -3.0, 1e30, -1e30, f64::NAN] {
        assert_eq!(
            quantize_i64(x, 1000.0),
            quantize_i64_saturating(x, 1000.0),
            "{x}"
        );
        assert_eq!(
            quantize_u32(x, 1000.0),
            quantize_u32_saturating(x, 1000.0),
            "{x}"
        );
    }
    assert_eq!(quantize_i64(f64::INFINITY, 1000.0), 0);
    assert_eq!(quantize_i64_saturating(f64::INFINITY, 1000.0), i64::MAX);
    assert_eq!(quantize_i64_saturating(f64::NEG_INFINITY, 1000.0), i64::MIN);
    assert_eq!(quantize_u32(f64::INFINITY, 1000.0), 0);
    assert_eq!(quantize_u32_saturating(f64::INFINITY, 1000.0), u32::MAX);
    assert_eq!(quantize_u32_saturating(f64::NEG_INFINITY, 1000.0), 0);
    assert_eq!(quantize_u32(1.5, 1000.0), 1500);
    assert_eq!(quantize_u32(-5.0, 1000.0), 0);
}
