//! Host fade axes: the measured mapping between seven shape presets and REAPER `(curvature, S)`.
//!
//! Design notes: docs/backend/hifishifter-kernel/fade_axes.md

/// Coordinates `(curvature, S)` of the seven shape presets on the new axes; the index is the
/// `C_FADE*SHAPE` preset number. The values come from the `legacy_shape_only` case of
/// `tests/fixtures/fade-axis-7.82.json`: write only `C_FADEINSHAPE = k`, read back
/// `D_FADEINDIR_NEW` / `D_FADEINDIR2_NEW`. The table's `0.5` is the host's reading verbatim, not
/// an exact half, so it is kept as is.
pub const HOST_FADE_PRESET_AXES: [(f64, f64); 7] = [
    (0.0, 0.0),  // 0 linear
    (0.5, 0.0),  // 1 mild convex (fast start)
    (-0.5, 0.0), // 2 mild concave (fast end)
    (1.0, 0.0),  // 3 steep convex (fast steep start)
    (-1.0, 0.0), // 4 steep concave (fast steep end)
    (0.0, 0.5),  // 5 mild S (slow start, slow end)
    (0.0, 1.0),  // 6 sharp S
];

/// Whether the preset number is in the table (an integer in `0..=6`).
pub fn is_host_fade_preset(shape: f64) -> bool {
    shape.fract() == 0.0 && (0.0..HOST_FADE_PRESET_AXES.len() as f64).contains(&shape)
}

/// Shape preset -> host new-axis coordinates. A non-integer or out-of-range shape returns `None`
/// instead of being clamped: the host silently turns an out-of-range `C_FADEINSHAPE` into another
/// shape (measured: writing `5.1` reads back `SHAPE=7`), so the caller must get `None` and report
/// an error rather than silently produce a shape the user did not choose.
pub fn host_fade_preset_axes(shape: f64) -> Option<(f64, f64)> {
    if !is_host_fade_preset(shape) {
        return None;
    }
    HOST_FADE_PRESET_AXES.get(shape as usize).copied()
}

/// Host new-axis coordinates -> shape preset number (**exact match**, tolerance `1e-9`). Display
/// only: when the host's `(c, S)` is exactly a table row the UI can name the preset instead of
/// passing HFS's own curve off as it. Outside the table (the user dragged the curvature slider,
/// or a host continuous value) returns `None`, which is the normal case, not an error.
pub fn host_fade_preset_for_axes(curvature: f64, s: f64) -> Option<f64> {
    if !curvature.is_finite() || !s.is_finite() {
        return None;
    }
    const EPSILON: f64 = 1e-9;
    HOST_FADE_PRESET_AXES
        .iter()
        .position(|(c, s0)| (c - curvature).abs() <= EPSILON && (s0 - s).abs() <= EPSILON)
        .map(|index| index as f64)
}

/// Default curvature `(fade in, fade out)` per shape preset, indexed by preset number. Kept in
/// step with the frontend `DEFAULT_FADE_DIR_BY_SHAPE` (`reaperFade.ts`); this is HFS's own `dir`
/// axis, and a preset curve must land on it to equal the preset itself. Switching shape must
/// reset to this value.
pub const HOST_FADE_DEFAULT_DIR: [(f64, f64); 7] = [
    (0.0, 0.0),  // 0 linear
    (0.0, 0.0),  // 1 mild convex (fast start)
    (1.0, -1.0), // 2 mild concave (fast end)
    (-1.0, 1.0), // 3 steep convex (fast steep start)
    (1.0, -1.0), // 4 steep concave (fast steep end)
    (0.0, 0.0),  // 5 mild S (slow start, slow end)
    (0.0, 0.0),  // 6 sharp S
];

/// Shape preset -> default curvature of that side; non-integer or out-of-range returns `0`
/// (linear).
pub fn host_fade_default_dir(shape: f64, is_out: bool) -> f64 {
    if !is_host_fade_preset(shape) {
        return 0.0;
    }
    let (in_, out) = HOST_FADE_DEFAULT_DIR[shape as usize];
    if is_out {
        out
    } else {
        in_
    }
}

#[cfg(test)]
mod tests;
