//! Whether two floats reported by the host are the same quantity: the one criterion repo-wide.
//!
//! Design notes: docs/backend/hifishifter-kernel/host_value.md
pub fn compatible(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-6 + 1e-9 * a.abs().max(b.abs())
}

#[cfg(test)]
mod tests {
    use super::compatible;

    #[test]
    fn identical_values_agree() {
        assert!(compatible(0.0, 0.0));
        assert!(compatible(-1.25, -1.25));
        assert!(compatible(4.0, 4.0));
    }

    /// An f32 round trip is the norm: `playback_rate` is f32 in the model, so against the host's
    /// f64 there is ~1e-7 relative error. It must count as the same quantity, or every rate
    /// change would hit "the host changed this clip before commit".
    #[test]
    fn an_f32_round_trip_still_agrees() {
        for rate in [0.25_f32, 0.5, 1.0, 1.5, 2.0, 4.0] {
            let projected = rate as f64;
            let host = (rate as f64) * (1.0 + 1e-7);
            assert!(compatible(projected, host), "f32 round-trip of {rate}");
        }
    }

    /// A real change must be seen: 1e-4 s is about 4 samples at 44.1 kHz.
    #[test]
    fn a_real_change_is_rejected() {
        assert!(!compatible(0.0, 1e-4));
        assert!(!compatible(1.0, 1.001));
        assert!(!compatible(48000.0, 48000.5));
    }

    /// Values near 0 have no usable relative term; the absolute term covers them.
    #[test]
    fn the_absolute_floor_covers_values_near_zero() {
        assert!(compatible(0.0, 5e-7));
        assert!(!compatible(0.0, 2e-6));
    }

    #[test]
    fn non_finite_values_never_agree() {
        assert!(!compatible(f64::NAN, f64::NAN));
        assert!(!compatible(f64::INFINITY, f64::INFINITY));
        assert!(!compatible(0.0, f64::NAN));
        assert!(!compatible(f64::INFINITY, 1.0));
    }
}
