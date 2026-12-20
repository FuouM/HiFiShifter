//! HiFiShifter's own fade shapes; length stays with the REAPER item, audio is handled only at
//! edges ARA explicitly delegates.
//!
//! Design notes: docs/backend/hifishifter-plugin/fade.md
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FadeStyle {
    pub in_shape: f64,
    pub out_shape: f64,
    pub in_dir: f64,
    pub out_dir: f64,
}
impl Default for FadeStyle {
    fn default() -> Self {
        Self {
            in_shape: 1.,
            out_shape: 1.,
            in_dir: 0.,
            out_dir: 0.,
        }
    }
}
impl FadeStyle {
    /// Curvature and preset are validated as in the kernel; never store NaN or unknown large
    /// values into the host component state. Shape uses `is_supported_fade_shape`, not `0.0..7.0`.
    pub fn validate(&self) -> Result<(), String> {
        if [self.in_shape, self.out_shape]
            .iter()
            .any(|value| !hifishifter_kernel::fade_curves::is_supported_fade_shape(*value))
            || [self.in_dir, self.out_dir]
                .iter()
                .any(|value| !value.is_finite() || !(-1.0..=1.0).contains(value))
        {
            return Err("invalid HiFiShifter fade shape/curvature".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::FadeStyle;

    /// The default (the landing value for new clips/missing fields) must validate.
    #[test]
    fn the_default_style_validates() {
        assert!(FadeStyle::default().validate().is_ok());
    }

    /// A shape is valid only inside the kernel curve family: integers `0..=6`, or the official
    /// fractional variants with base `1` / `5` / `6` (e.g. `1.5` / `6.9`). Other values would
    /// silently degrade to linear in `resolve_shape` and must be rejected here.
    #[test]
    fn unsupported_shapes_are_rejected_instead_of_silently_degrading() {
        for shape in [0.5, 2.5, 3.7, 7.0, -1.0, f64::NAN, f64::INFINITY] {
            let style = FadeStyle {
                in_shape: shape,
                ..FadeStyle::default()
            };
            assert!(style.validate().is_err(), "shape {shape} must be rejected");
            let style = FadeStyle {
                out_shape: shape,
                ..FadeStyle::default()
            };
            assert!(style.validate().is_err(), "shape {shape} must be rejected");
        }
    }

    /// Integer presets and official fractional variants (base 1 / 5 / 6) are valid. Differs
    /// deliberately from the write-back path (`host_edit::validate_fade_axes` accepts only shapes
    /// that map to a preset, so `6.5` is rejected there): storable does not mean writable.
    #[test]
    fn integer_presets_and_official_variants_are_accepted() {
        for shape in [0.0, 1.0, 3.0, 6.0, 1.5, 5.2, 6.5, 6.9] {
            let style = FadeStyle {
                in_shape: shape,
                out_shape: shape,
                ..FadeStyle::default()
            };
            assert!(style.validate().is_ok(), "shape {shape} must be accepted");
        }
    }

    /// Curvature must be finite and within [-1, 1].
    #[test]
    fn curvature_outside_the_unit_range_is_rejected() {
        for dir in [-1.5, 1.5, f64::NAN, f64::INFINITY] {
            let style = FadeStyle {
                in_dir: dir,
                ..FadeStyle::default()
            };
            assert!(style.validate().is_err(), "dir {dir} must be rejected");
            let style = FadeStyle {
                out_dir: dir,
                ..FadeStyle::default()
            };
            assert!(style.validate().is_err(), "dir {dir} must be rejected");
        }
        // Endpoints themselves are valid.
        assert!(FadeStyle {
            in_dir: -1.0,
            out_dir: 1.0,
            ..FadeStyle::default()
        }
        .validate()
        .is_ok());
    }
}
