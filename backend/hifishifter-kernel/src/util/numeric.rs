//! Small numeric helpers shared across the kernel: clamps, cache-key quantizers, Hann window.

pub fn clamp11(x: f32) -> f32 {
    x.clamp(-1.0, 1.0)
}

pub fn clamp11_f64(x: f64) -> f64 {
    x.clamp(-1.0, 1.0)
}

/// Quantizes to `round(x * scale)`; non-finite input maps to 0.
pub fn quantize_i64(x: f64, scale: f64) -> i64 {
    if !x.is_finite() {
        return 0;
    }
    (x * scale).round() as i64
}

/// Quantizes to `round(x * scale)` clamped to `0..=u32::MAX`; non-finite input maps to 0.
pub fn quantize_u32(x: f64, scale: f64) -> u32 {
    if !x.is_finite() {
        return 0;
    }
    let v = (x * scale).round();
    if v <= 0.0 {
        0
    } else if v > (u32::MAX as f64) {
        u32::MAX
    } else {
        v as u32
    }
}

/// Like [`quantize_i64`] but +-infinity saturates to `i64::MAX`/`i64::MIN` (NaN maps to 0).
/// Formant cache keys depend on this; they differ from `quantize_i64` only for infinite input.
pub fn quantize_i64_saturating(value: f64, scale: f64) -> i64 {
    (value * scale).round() as i64
}

/// Like [`quantize_u32`] but +infinity saturates to `u32::MAX` (NaN and -infinity map to 0).
pub fn quantize_u32_saturating(value: f64, scale: f64) -> u32 {
    (value * scale).round().clamp(0.0, u32::MAX as f64) as u32
}

/// Symmetric Hann window (`N - 1` denominator, not periodic) of length `len`.
pub fn hann_window(len: usize) -> Vec<f32> {
    if len == 0 {
        return vec![];
    }
    if len == 1 {
        return vec![1.0];
    }

    let denom = (len - 1) as f32;
    let mut w = Vec::with_capacity(len);
    for n in 0..len {
        let x = (2.0 * std::f32::consts::PI * (n as f32)) / denom;
        w.push(0.5 - 0.5 * x.cos());
    }
    w
}

#[cfg(test)]
mod tests;
