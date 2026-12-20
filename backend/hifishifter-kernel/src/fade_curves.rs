//! Mathematical core of REAPER-style clip fade-in/out curves, formula-level identical to the
//! frontend `reaperFade.ts`; change one side only together with the other.
//!
//! Design notes: docs/backend/hifishifter-kernel/fade_curves.md

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Safe exponent range (in step with TS E_MIN/E_MAX).
const E_MIN: f64 = 0.01;
const E_MAX: f64 = 64.0;

/// Power-family preset world-axis parameters: (p0, u0, k); in step with TS POWER_ANCHORS.
fn power_anchor(base: i64) -> Option<(f64, f64, f64)> {
    match base {
        // linear: full-range view
        0 => Some((1.0, 0.0, 2.4)),
        // fast_start: linear point z~0.33 (user-measured by eye)
        1 => Some((0.45, 0.0, 3.490_918_464_985)),
        // fast_end
        2 => Some((3.2, 1.0, 1.678_071_905_112_637_8)),
        // steep fast_start
        3 => Some((0.10, -1.0, std::f64::consts::LOG2_10)),
        // steep fast_end
        4 => Some((8.0, 1.0, 3.0)),
        _ => None,
    }
}

/// S-family preset parameters (a0, ks); in step with TS S_ANCHORS (steep is clearly steeper).
fn s_anchor(base: i64) -> Option<(f64, f64)> {
    match base {
        5 => Some((2.2, 0.9)),
        6 => Some((7.0, 1.3)),
        _ => None,
    }
}

enum ShapeSpec {
    Power { p0: f64, u0: f64, k: f64 },
    SmoothS { a0: f64, ks: f64 },
    EqualPower,
    LinearPower,
}

fn resolve_shape(shape: f64) -> ShapeSpec {
    if !shape.is_finite() {
        return ShapeSpec::LinearPower;
    }
    let base = shape.trunc() as i64;
    let has_fraction = (shape - shape.trunc()).abs() > f64::EPSILON;
    if has_fraction {
        return match base {
            1 => ShapeSpec::EqualPower,
            5 | 6 => ShapeSpec::SmoothS { a0: 7.0, ks: 1.3 },
            _ => ShapeSpec::LinearPower,
        };
    }
    if let Some((p0, u0, k)) = power_anchor(base) {
        return ShapeSpec::Power { p0, u0, k };
    }
    if let Some((a0, ks)) = s_anchor(base) {
        return ShapeSpec::SmoothS { a0, ks };
    }
    ShapeSpec::LinearPower
}

/// Whether the shape number is genuinely supported by the curve family (integer `0..=6`, or the
/// official fractional variants `1.x` / `5.x` / `6.x`). `resolve_shape` silently degrades any
/// other input to `LinearPower` (e.g. `0.5` renders as linear), a "saves fine, reads back changed"
/// trap; use this to guard before persisting a shape. It matches the accepted domain of
/// `resolve_shape` exactly.
pub fn is_supported_fade_shape(shape: f64) -> bool {
    if !shape.is_finite() {
        return false;
    }
    let base = shape.trunc();
    if (shape - base).abs() <= f64::EPSILON {
        return (0.0..=6.0).contains(&base);
    }
    matches!(base as i64, 1 | 5 | 6)
}

fn core_ascending(spec: &ShapeSpec, u: f64, x: f64) -> f64 {
    match spec {
        ShapeSpec::EqualPower => {
            let s = (x * std::f64::consts::FRAC_PI_2).sin();
            s * s
        }
        ShapeSpec::SmoothS { a0, ks } => {
            let a = (*a0 * (ks * u).exp2()).max(1.0);
            let xa = x.powf(a);
            xa / (xa + (1.0 - x).powf(a))
        }
        ShapeSpec::Power { p0, u0, k } => {
            let mut e = (p0.log2() + k * (u - *u0)).exp2();
            e = e.clamp(E_MIN, E_MAX);
            x.powf(e)
        }
        ShapeSpec::LinearPower => {
            let e = (2.4 * u).exp2().clamp(E_MIN, E_MAX);
            x.powf(e)
        }
    }
}

/// Computes the fade gain (direction-aware entry; same semantics as TS fadeGainSigned).
/// `mode_out=false` is fade-in (rising); `true` is fade-out (falling; time mirror and sigma
/// normalization done inside). Endpoints are exact (fade-in g(0)=0, g(1)=1; fade-out reversed).
/// Landing: the last `FADE_LANDING_FRAC` of a fade-out / first of a fade-in is multiplied by a
/// raised-cosine window, giving zero slope at the end and a bounded per-frame gain step (no click).
pub fn fade_gain_signed(shape: f64, dir: f64, mode_out: bool, t: f64) -> f64 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dir = if dir.is_finite() {
        dir.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    if mode_out {
        if t <= 0.0 {
            return 1.0;
        }
        if t >= 1.0 {
            return 0.0;
        }
    } else if t <= 0.0 {
        return 0.0;
    } else if t >= 1.0 {
        return 1.0;
    }
    let sigma: f64 = if mode_out { -1.0 } else { 1.0 };
    let u = sigma * dir;
    let x = if mode_out { 1.0 - t } else { t };
    let spec = resolve_shape(shape);
    let gain = core_ascending(&spec, u, x) * landing_window(t, mode_out);
    if gain.is_finite() {
        gain
    } else {
        x
    }
}

/// Fade-in evaluation for the legacy calling shape (all current consumers use the signed/LUT
/// path; the API is kept).
pub fn fade_gain(shape: f64, dir: f64, t: f64) -> f64 {
    fade_gain_signed(shape, dir, false, t)
}

// -- Host continuous two axes (curvature, S) -> curve ------------------------------------
// Formula-level identical to the frontend `reaperFade.fadeGainAxes` (both sides pin the same
// sample points with golden tests); change one side only together with the other. The model is
// the composition `g(x) = S_a(x^e)` with `e = E(curvature)` and `a = A(S)`; see the design notes.

#[derive(Clone, Copy)]
struct HermiteSegment {
    x0: f64,
    h: f64,
    y0: f64,
    y1: f64,
    m0h: f64,
    m1h: f64,
}

/// Compiles a `(coordinate, value)` knot table into a monotone-preserving C1 piecewise cubic
/// (Fritsch-Carlson).
fn compile_monotone_cubic(knots: &[(f64, f64)]) -> Vec<HermiteSegment> {
    let n = knots.len();
    let mut h = Vec::with_capacity(n - 1);
    let mut delta = Vec::with_capacity(n - 1);
    for i in 0..n - 1 {
        let dx = knots[i + 1].0 - knots[i].0;
        h.push(dx);
        delta.push((knots[i + 1].1 - knots[i].1) / dx);
    }
    let mut m = vec![0.0_f64; n];
    for i in 1..n - 1 {
        if delta[i - 1] * delta[i] <= 0.0 {
            continue;
        }
        let w1 = 2.0 * h[i] + h[i - 1];
        let w2 = h[i] + 2.0 * h[i - 1];
        m[i] = (w1 + w2) / (w1 / delta[i - 1] + w2 / delta[i]);
    }
    for (i, d) in [(0usize, delta[0]), (n - 1, delta[n - 2])] {
        if d == 0.0 || m[i] * d < 0.0 {
            m[i] = 0.0;
        } else if m[i].abs() > (3.0 * d).abs() {
            m[i] = 3.0 * d;
        }
    }
    (0..n - 1)
        .map(|i| HermiteSegment {
            x0: knots[i].0,
            h: h[i],
            y0: knots[i].1,
            y1: knots[i + 1].1,
            m0h: h[i] * m[i],
            m1h: h[i] * m[i + 1],
        })
        .collect()
}

/// Evaluates on the compiled segments; at a knot it returns the knot's original value (so
/// presets are exact point by point).
fn sample_monotone_cubic(segments: &[HermiteSegment], x: f64) -> f64 {
    let first = segments[0];
    if x <= first.x0 {
        return first.y0;
    }
    let last = segments[segments.len() - 1];
    if x >= last.x0 + last.h {
        return last.y1;
    }
    let (mut lo, mut hi) = (0usize, segments.len() - 1);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if x < segments[mid].x0 + segments[mid].h {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let s = segments[lo];
    let u = (x - s.x0) / s.h;
    let u2 = u * u;
    let u3 = u2 * u;
    (2.0 * u3 - 3.0 * u2 + 1.0) * s.y0
        + (u3 - 2.0 * u2 + u) * s.m0h
        + (-2.0 * u3 + 3.0 * u2) * s.y1
        + (u3 - u2) * s.m1h
}

/// Curvature to power-family exponent anchors: the `p0` of each power preset (the exponent at that
/// preset's default direction).
fn curvature_exponent_knots() -> Vec<(f64, f64)> {
    let p = |base: i64| power_anchor(base).map(|a| a.0).unwrap_or(1.0);
    vec![
        (-1.0, p(4)),
        (-0.5, p(2)),
        (0.0, p(0)),
        (0.5, p(1)),
        (1.0, p(3)),
    ]
}

/// S to S-family steepness anchors: the `a0` of the two S presets; the negative half mirrors as
/// `a(-S) = 1/a(S)`. `S_{1/a}` is exactly the functional inverse of `S_a`, so negative S is the
/// "reverse S" of positive S. The negative half has no measured data (the table only has
/// `S` in {0, 0.5, 1}), so this mirror is a bounded extrapolation awaiting evidence.
fn s_steepness_knots() -> Vec<(f64, f64)> {
    let a = |base: i64| s_anchor(base).map(|a| a.0).unwrap_or(1.0);
    vec![
        (-1.0, 1.0 / a(6)),
        (-0.5, 1.0 / a(5)),
        (0.0, 1.0),
        (0.5, a(5)),
        (1.0, a(6)),
    ]
}

fn curvature_log2_segments() -> &'static [HermiteSegment] {
    static CELL: std::sync::OnceLock<Vec<HermiteSegment>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| {
        let knots = curvature_exponent_knots()
            .into_iter()
            .map(|(c, e)| (c, e.log2()))
            .collect::<Vec<_>>();
        compile_monotone_cubic(&knots)
    })
}

fn s_log2_segments() -> &'static [HermiteSegment] {
    static CELL: std::sync::OnceLock<Vec<HermiteSegment>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| {
        let knots = s_steepness_knots()
            .into_iter()
            .map(|(s, a)| (s, a.log2()))
            .collect::<Vec<_>>();
        compile_monotone_cubic(&knots)
    })
}

/// Symmetric ratio curve of the S family: `a = 1` is the identity, `a > 1` slow start and slow
/// end, `a < 1` the reverse.
fn s_warp(y: f64, a: f64) -> f64 {
    if y <= 0.0 {
        return 0.0;
    }
    if y >= 1.0 {
        return 1.0;
    }
    let ya = y.powf(a);
    ya / (ya + (1.0 - y).powf(a))
}

/// Evaluates the host's two continuous axes (formula-level identical to the frontend
/// `reaperFade.fadeGainAxes`). A single continuous function: no branch jumps, orthogonal axes,
/// and point-for-point equal to each preset curve at the seven measured preset coordinates.
pub fn fade_gain_axes(curvature: f64, s: f64, mode_out: bool, t: f64) -> f64 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if mode_out {
        if t <= 0.0 {
            return 1.0;
        }
        if t >= 1.0 {
            return 0.0;
        }
    } else if t <= 0.0 {
        return 0.0;
    } else if t >= 1.0 {
        return 1.0;
    }
    let c = if curvature.is_finite() {
        curvature.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let sv = if s.is_finite() {
        s.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let x = if mode_out { 1.0 - t } else { t };
    let e = (2.0_f64)
        .powf(sample_monotone_cubic(curvature_log2_segments(), c))
        .clamp(E_MIN, E_MAX);
    let inner = if e == 1.0 { x } else { x.powf(e) };
    let a = (2.0_f64).powf(sample_monotone_cubic(s_log2_segments(), sv));
    let gain = (if a == 1.0 { inner } else { s_warp(inner, a) }) * landing_window(t, mode_out);
    if gain.is_finite() {
        gain
    } else {
        x
    }
}

/// Builds the complete fade lookup table of a host two-axis curve (both endpoints, N+1 entries).
pub fn build_fade_lut_axes(curvature: f64, s: f64, mode_out: bool) -> Vec<f32> {
    (0..=FADE_LUT_SIZE)
        .map(|i| fade_gain_axes(curvature, s, mode_out, i as f64 / FADE_LUT_SIZE as f64) as f32)
        .collect()
}

pub const FADE_LUT_SIZE: usize = 1024;

/// Landing-window length (fraction of normalized progress): the tail of a fade-out / head of a
/// fade-in is covered by the raised-cosine window. 1/8 keeps the per-frame gain step of a 10 ms
/// fade (N~480) at most ~2.4% even in the worst slow-then-fast case (e~0.04), inaudible; a smaller
/// tau would shrink the residual step to within one sample. The middle of the curve (the golden
/// anchor range) is unaffected.
pub const FADE_LANDING_FRAC: f64 = 0.125;

/// Raised-cosine landing window: fade-out takes values on (1-tau, 1], fade-in on [0, tau). The
/// window is 1 at t=1-tau (fade-out; derivative 0, C1 with the original curve) and 0 at t=1;
/// fade-in is 1 at t=tau and 0 at t=0; outside the window it is always 1.
#[inline]
fn landing_window(t: f64, mode_out: bool) -> f64 {
    let tau = FADE_LANDING_FRAC;
    let u = if mode_out {
        let lo = 1.0 - tau;
        if t <= lo {
            return 1.0;
        }
        (t - lo) / tau
    } else {
        if t >= tau {
            return 1.0;
        }
        (tau - t) / tau
    };
    let x = u * std::f64::consts::FRAC_PI_2;
    let c = x.cos();
    c * c
}

/// Builds a complete fade lookup table (both endpoints, N+1 entries). `mode_out` decides the sigma
/// direction mirror; the table is still sampled in ascending progress, and a fade-out consumer
/// indexes by remaining ratio to get the correct time-mirrored trajectory (see mix.rs/mixdown.rs).
pub fn build_fade_lut(shape: f64, dir: f64, mode_out: bool) -> Vec<f32> {
    (0..=FADE_LUT_SIZE)
        .map(|i| fade_gain_signed(shape, dir, mode_out, i as f64 / FADE_LUT_SIZE as f64) as f32)
        .collect()
}

/// In-process LUT cache keyed by (shape bits, dir bits, mode_out). Entries are shared by `Arc`: a
/// hit only bumps a reference count and never clones the table.
pub struct FadeLutCache {
    entries: Mutex<HashMap<(u64, u64, bool), Arc<Vec<f32>>>>,
}

impl FadeLutCache {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn lut(&self, shape: f64, dir: f64, mode_out: bool) -> Arc<Vec<f32>> {
        let key = (shape.to_bits(), dir.to_bits(), mode_out);
        if let Ok(map) = self.entries.lock() {
            if let Some(hit) = map.get(&key) {
                return hit.clone();
            }
        }
        let table = Arc::new(build_fade_lut(shape, dir, mode_out));
        if let Ok(mut map) = self.entries.lock() {
            if map.len() > 256 {
                map.clear();
            }
            map.insert(key, Arc::clone(&table));
        }
        table
    }
}

impl Default for FadeLutCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Process-wide shared LUT cache (mix and export share it). `mode_out=true` builds the table
/// after the fade-out side's sigma mirror. Consumers: fade-in index = progress x N; fade-out index
/// = remaining ratio x N (entry x is the moment "ratio x remains"), so time decays from g(x=1) to
/// g(x=0) and the mirror needs no reversed table.
pub fn global_fade_lut(shape: f64, dir: f64, mode_out: bool) -> Arc<Vec<f32>> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<FadeLutCache> = OnceLock::new();
    CACHE
        .get_or_init(FadeLutCache::new)
        .lut(shape, dir, mode_out)
}

/// Fade parameters of one clip (constant per frame): fade-in/out frame counts and shape LUTs,
/// fade-out interval start, clip total length. The app's preview path (`audio_engine/mix.rs`) and
/// the export path (`mixdown.rs`) share this one struct; a struct rather than 7 positional
/// parameters because nearly all of them have the same type (see the design notes).
#[derive(Clone, Copy)]
pub struct ClipFade<'a> {
    pub fade_in_frames: u64,
    pub fade_in_lut: Option<&'a [f32]>,
    /// Start of the fade-out interval (local frames); supplied by the caller after content shrink.
    pub fade_zone_start: u64,
    pub fade_out_frames: u64,
    pub fade_out_lut: Option<&'a [f32]>,
    pub clip_total_frames: u64,
}

impl ClipFade<'_> {
    /// Fade gain (fade-in x fade-out) at local frame `local_in_clip`, multiplied onto the base
    /// gain; `0.0` = the frame is silent (the fade-out has finished). Contract: fade-in samples
    /// at the frame centre (the first frame uses `1/N`, never a hard 0); the fade-out table is
    /// indexed by consumed progress inside the interval (1 at t=0 to 0 at t=1; using the
    /// remaining ratio would turn the fade-out into a fade-in); progress runs from `1/N` to 1
    /// (endpoint locked, so the last frame of an N-frame interval is exactly 0, avoiding a gain
    /// step click); the interval start comes from the caller (it shrinks when content runs out);
    /// progress > 1 (a shrunk fade-out finished before this frame) means the frame is silent.
    #[inline]
    pub fn gain_at(&self, local_in_clip: u64) -> f32 {
        let mut g = 1.0_f32;
        if self.fade_in_frames > 0 && local_in_clip < self.fade_in_frames {
            g *= match self.fade_in_lut {
                Some(lut) => sample_fade_lut(
                    lut,
                    ((local_in_clip + 1) as f64 / self.fade_in_frames as f64)
                        * FADE_LUT_SIZE as f64,
                ),
                None => ((local_in_clip + 1) as f32 / self.fade_in_frames as f32).clamp(0.0, 1.0),
            };
        }
        if self.fade_out_frames > 0
            && local_in_clip >= self.fade_zone_start
            && local_in_clip < self.clip_total_frames
        {
            let progress = (local_in_clip - self.fade_zone_start + 1) as f64
                / self.fade_out_frames.max(1) as f64;
            if progress <= 1.0 {
                g *= match self.fade_out_lut {
                    Some(lut) => sample_fade_lut(lut, progress * FADE_LUT_SIZE as f64),
                    None => (progress as f32).clamp(0.0, 1.0),
                };
            } else {
                g = 0.0;
            }
        }
        g
    }
}

/// Reads the gain from a LUT (index is a float frame position, linearly interpolated; out of
/// range returns the boundary value).
pub fn sample_fade_lut(table: &[f32], index: f64) -> f32 {
    if table.is_empty() {
        return 1.0;
    }
    if index <= 0.0 {
        return table[0];
    }
    let last = table.len() - 1;
    if index >= last as f64 {
        return table[last];
    }
    let i = index.floor() as usize;
    let frac = (index - i as f64) as f32;
    table[i] * (1.0 - frac) + table[i + 1] * frac
}

#[cfg(test)]
mod tests;
