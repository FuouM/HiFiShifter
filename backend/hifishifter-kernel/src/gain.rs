//! Linear value range and layering semantics of Clip / Take / Track gain.
//!
//! Design notes: docs/backend/hifishifter-kernel/gain.md

/// Linear gain floor (0 = −inf dB, silence).
pub const GAIN_MIN: f32 = 0.0;

/// Linear gain ceiling (16 = +24.08 dB, the REAPER item gain limit).
pub const GAIN_MAX: f32 = 16.0;

/// Display floor (REAPER readout minimum): below it shows -inf.
pub const GAIN_FLOOR_DB: f64 = -150.0;

/// Linear value of the display floor: 10^(−150/20) ≈ 3.1622777e−8.
///
/// Positive values below it are zeroed, so the UI never shows −inf while the mix still has signal.
pub const GAIN_FLOOR: f32 = 3.162_277_7e-8;

/// Product ceiling when two layers are both boosted (16 × 16).
///
/// Overflow guard only, not a second clamp on one layer: item +12 dB and take +12 dB stack to
/// +24 dB (16×), not back down to the +24.08 dB single-layer limit.
pub const GAIN_PRODUCT_MAX: f32 = GAIN_MAX * GAIN_MAX;

/// Which side applies the gain layers.
///
/// The standalone app / export multiplies item × take × track itself; in the ARA plugin the
/// host applies all three, so plugin rendering must stay dry (1.0) or a knob is applied twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GainScope {
    /// Standalone app / export: this process applies all gain layers.
    #[default]
    AppOwned,
    /// ARA plugin: the host applies all gain layers; this process only displays and writes back.
    HostOwned,
}

/// Clamps a non-negative layer (item / track) into [0, 16].
///
/// - NaN → 1.0 (neutral; a bad field must not mute or blast the clip);
/// - ≤ 0 or below the display floor → 0 (the only silence representation);
/// - +inf → 16; −inf → 0.
pub fn clamp_gain(value: f32) -> f32 {
    if value.is_nan() {
        return 1.0;
    }
    if value <= 0.0 || value < GAIN_FLOOR {
        return 0.0;
    }
    value.min(GAIN_MAX)
}

/// Clamps the take layer into [−16, 16], preserving the sign (negative = polarity inversion).
///
/// Magnitudes below the display floor become 0; NaN → 1.0. −32 → −16.
pub fn clamp_take_gain(value: f32) -> f32 {
    if value.is_nan() {
        return 1.0;
    }
    let magnitude = value.abs();
    if magnitude < GAIN_FLOOR {
        return 0.0;
    }
    value.clamp(-GAIN_MAX, GAIN_MAX)
}

/// Linear → dB; silence returns None (not −150, which would say "very quiet" for "no sound").
pub fn gain_to_db(linear: f32) -> Option<f64> {
    let gain = clamp_gain(linear);
    if gain <= 0.0 {
        None
    } else {
        // f32 GAIN_FLOOR and the f64 −150 endpoint are not bit-identical; lift the result to
        // the display floor so the smallest representable value is not judged silent.
        Some((20.0 * f64::from(gain).log10()).max(GAIN_FLOOR_DB))
    }
}

/// dB → linear; below −150 dB or non-finite → 0 (silence).
///
/// Strictly less than: −150 dB itself is still the smallest representable non-zero value.
pub fn db_to_gain(db: f64) -> f32 {
    if !db.is_finite() || db < GAIN_FLOOR_DB {
        0.0
    } else {
        (10f64.powf(db / 20.0) as f32).min(GAIN_MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_upper_bound_is_the_reaper_item_gain_limit() {
        let db = 20.0 * GAIN_MAX.log10();
        assert!(
            (db - 24.08).abs() < 0.01,
            "GAIN_MAX 应等于 +24.08 dB，实际 {db:.3} dB"
        );
    }

    #[test]
    fn silence_is_the_only_zero() {
        assert_eq!(clamp_gain(0.0), 0.0);
        assert_eq!(clamp_gain(-0.0), 0.0);
        assert_eq!(clamp_gain(1.0), 1.0);
        assert_eq!(clamp_gain(GAIN_MAX), GAIN_MAX);
    }

    #[test]
    fn sub_floor_values_canonicalise_to_silence() {
        assert_eq!(clamp_gain(GAIN_FLOOR * 0.5), 0.0);
        assert!(clamp_gain(GAIN_FLOOR) > 0.0);
        assert_eq!(db_to_gain(GAIN_FLOOR_DB - 0.001), 0.0);
        assert!(db_to_gain(GAIN_FLOOR_DB) > 0.0);
    }

    #[test]
    fn take_gain_keeps_the_polarity_sign() {
        assert_eq!(clamp_take_gain(-0.25), -0.25);
        assert_eq!(clamp_take_gain(-32.0), -GAIN_MAX);
        assert_eq!(clamp_take_gain(32.0), GAIN_MAX);
        assert_eq!(clamp_take_gain(-0.0), 0.0);
    }

    #[test]
    fn take_gain_rejects_out_of_range_magnitudes() {
        assert_eq!(clamp_take_gain(f32::INFINITY), GAIN_MAX);
        assert_eq!(clamp_take_gain(f32::NEG_INFINITY), -GAIN_MAX);
        assert_eq!(clamp_take_gain(GAIN_FLOOR * 0.5), 0.0);
    }

    #[test]
    fn db_roundtrip_is_lossless_above_the_floor() {
        for linear in [1.0f32, 0.5, 2.0, GAIN_MAX, GAIN_FLOOR] {
            let db = gain_to_db(linear).unwrap();
            let back = db_to_gain(db);
            assert!(
                (back - linear).abs() <= linear * 1e-5,
                "{linear} -> {db} -> {back}"
            );
        }
        assert_eq!(gain_to_db(0.0), None);
    }

    #[test]
    fn nan_falls_back_to_unity_on_every_layer() {
        assert_eq!(clamp_gain(f32::NAN), 1.0);
        assert_eq!(clamp_take_gain(f32::NAN), 1.0);
        assert_eq!(db_to_gain(f64::NAN), 0.0);
    }
}
