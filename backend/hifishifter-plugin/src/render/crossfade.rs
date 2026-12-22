//! Equal-power transition between two signals.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/crossfade.md

/// Equal-power crossfade gains `(old, new)` with `old² + new² = 1`.
///
/// `t` is progress (0 = all old, 1 = all new), clamped to `[0, 1]`. Uses cos/sin so the
/// slope is zero at both ends (see the design notes).
#[inline]
pub(crate) fn equal_power(t: f32) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    let angle = t * std::f32::consts::FRAC_PI_2;
    (angle.cos(), angle.sin())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invariant: the squared gains always sum to 1 (the definition of equal power).
    #[test]
    fn the_two_gains_always_sum_to_unit_power() {
        for step in 0..=100 {
            let (old, new) = equal_power(step as f32 / 100.0);
            assert!(
                (old * old + new * new - 1.0).abs() < 1e-5,
                "t={step} old={old} new={new}"
            );
        }
    }

    /// Endpoints must be exactly 0/1, or the seam keeps a fixed level step.
    #[test]
    fn the_endpoints_are_exact() {
        assert_eq!(equal_power(0.0), (1.0, 0.0));
        let (old, new) = equal_power(1.0);
        assert!(old.abs() < 1e-7 && (new - 1.0).abs() < 1e-7, "{old} {new}");
    }

    /// Out-of-range progress is clamped (callers count integer frames and may overshoot by one).
    #[test]
    fn out_of_range_progress_is_clamped() {
        assert_eq!(equal_power(-1.0), (1.0, 0.0));
        let (old, new) = equal_power(2.0);
        assert!(old.abs() < 1e-7 && (new - 1.0).abs() < 1e-7);
    }

    /// The midpoint keeps the power of two uncorrelated signals.
    ///
    /// A linear blend gives power `0.25+0.25 = 0.5` (-3 dB) at the midpoint; equal power gives 1.0.
    #[test]
    fn the_midpoint_keeps_the_power_of_two_uncorrelated_signals() {
        let (old, new) = equal_power(0.5);
        let power = old * old + new * new;
        assert!((power - 1.0).abs() < 1e-5, "power={power}");
        // Linear midpoint power is 0.5: the dip this module avoids.
        let linear_power = 0.5 * 0.5 + 0.5 * 0.5;
        assert!(power > linear_power * 1.9, "等功率必须显著高于线性");
    }
}
