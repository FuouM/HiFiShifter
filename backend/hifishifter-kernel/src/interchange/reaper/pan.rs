//! Pan sign conversion between REAPER and HiFiShifter.
//!
//! REAPER PANENV/PANENV2/VOLPAN[1] has the opposite sign of HiFiShifter pan curves:
//! REAPER -1 = right, +1 = left; HiFiShifter -1 = left, +1 = right. Convert only at the
//! import/export boundary. Source: REAPER 7.85 headless render (PANENV2 -1 is right only).

/// REAPER pan value to HiFiShifter pan value.
pub(crate) fn reaper_pan_to_hifi(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (-value).clamp(-1.0, 1.0)
}

/// HiFiShifter pan value to REAPER pan value.
pub(crate) fn hifi_pan_to_reaper(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (-value).clamp(-1.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pan_sign_flips_at_the_reaper_boundary() {
        assert_eq!(reaper_pan_to_hifi(-1.0), 1.0);
        assert_eq!(reaper_pan_to_hifi(1.0), -1.0);
        assert_eq!(reaper_pan_to_hifi(0.25), -0.25);
        assert_eq!(hifi_pan_to_reaper(-0.25), 0.25);
    }

    #[test]
    fn non_finite_values_fall_back_to_center() {
        assert_eq!(reaper_pan_to_hifi(f64::NAN), 0.0);
        assert_eq!(hifi_pan_to_reaper(f64::INFINITY), 0.0);
    }

    #[test]
    fn conversion_is_an_involution() {
        for v in [-1.0, -0.75, -0.1, 0.0, 0.1, 0.75, 1.0] {
            assert!((reaper_pan_to_hifi(reaper_pan_to_hifi(v)) - v).abs() < 1e-12);
        }
    }
}
