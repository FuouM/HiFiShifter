//! Rd of the LF glottal-source model: fitting and per-harmonic gain (the core of tension).
//!
//! Design notes: docs/backend/hifishifter-kernel/glottal_rd.md

use std::f64::consts::PI;

// ─── LF glottal model ─────────────────────────────────────────────────────────

/// Timing parameters of the LF model (as fractions of the period T0) and excitation amplitude.
#[derive(Debug, Clone, Copy)]
pub struct LfModelParams {
    pub tp: f64,
    pub te: f64,
    pub ta: f64,
    pub t0: f64,
    pub ee: f64,
}

/// Expanded model coefficients (for spectrum evaluation).
#[derive(Debug, Clone, Copy, Default)]
struct LfParam {
    t0: f64,
    te: f64,
    tp: f64,
    ta: f64,
    wg: f64,
    sin_wg_te: f64,
    cos_wg_te: f64,
    e: f64,
    a_coef: f64,
    a: f64,
    e0: f64,
    scale: f64,
}

/// LF glottal-source model.
pub struct LfModel;

impl LfModel {
    /// LF timing parameters from Rd (fit of Fant 1995 / Huber & Roebel 2014).
    ///
    /// The breakpoints `rd = 0.21` / `rd = 2.7` come from the original fit ranges; do not change.
    pub fn from_rd(rd: f64, t0: f64, ee: f64) -> LfModelParams {
        let rap = if rd < 0.21 {
            1e-6
        } else if rd < 2.7 {
            (-1.0 + 4.8 * rd) / 100.0
        } else {
            0.323 / rd
        };
        let oqupp = 1.0 - 1.0 / (2.17 * rd);
        let (rkp, rgp) = if rd < 2.7 {
            let rkp = (22.4 + 11.8 * rd) / 100.0;
            let rgp = 0.25 * rkp / ((0.11 * rd) / (0.5 + 1.2 * rkp) - rap);
            (rkp, rgp)
        } else {
            let rgp = 9.3552e-3 + 596e-2 / (7.96 - 2.0 * oqupp);
            let rkp = 2.0 * rgp * oqupp - 1.0428;
            (rkp, rgp)
        };
        let tp = 1.0 / (2.0 * rgp);
        let te = tp * (rkp + 1.0);
        LfModelParams {
            tp,
            te,
            ta: rap,
            t0,
            ee,
        }
    }

    fn e_func(x: f64, p: &LfParam) -> f64 {
        1.0 - ((p.te - p.t0) * x).exp() - p.ta * x
    }

    fn a_func(x: f64, p: &LfParam) -> f64 {
        let c = p.wg * p.wg * p.sin_wg_te * p.a_coef - p.wg * p.cos_wg_te;
        p.sin_wg_te * p.a_coef * x * x + p.sin_wg_te * x + p.wg * (-x * p.te).exp() + c
    }

    fn a_deriv(x: f64, p: &LfParam) -> f64 {
        2.0 * p.sin_wg_te * p.a_coef * x + p.sin_wg_te - p.wg * p.te * (-x * p.te).exp()
    }

    /// 8 Newton iterations for a (the original uses a fixed 8, no convergence test).
    fn newton_search(p: &LfParam) -> f64 {
        let mut a = 0.0;
        for _ in 0..8 {
            let d = Self::a_deriv(a, p);
            if d == 0.0 || !d.is_finite() {
                break;
            }
            a -= Self::a_func(a, p) / d;
        }
        a
    }

    fn param_from_model(model: LfModelParams) -> LfParam {
        let mut scale = 1.0;
        const MAX_HZ: f64 = 800.0;
        let mut t0 = model.t0;
        // f0 above 800 Hz uses a scaled model approximation (the LF model's effective limit).
        if t0 < 1.0 / MAX_HZ {
            scale = 1.0 / t0 / MAX_HZ;
            t0 = 1.0 / MAX_HZ;
        }
        let mut ret = LfParam {
            t0,
            te: t0 * model.te,
            tp: t0 * model.tp,
            ta: t0 * model.ta,
            scale,
            ..Default::default()
        };
        ret.wg = PI / ret.tp;
        ret.sin_wg_te = (ret.wg * ret.te).sin();
        ret.cos_wg_te = (ret.wg * ret.te).cos();

        let p0 = ret;
        let e = fzero(|x| Self::e_func(x, &p0), 1.0, 2.0 / (ret.ta + 1e-9));
        let e_te_t0 = (e * (ret.te - ret.t0)).exp();
        ret.a_coef =
            (1.0 - e_te_t0) / (e * e * ret.ta) + (ret.te - ret.t0) * e_te_t0 / (e * ret.ta);
        ret.e = e;
        ret.a = Self::newton_search(&ret);
        ret.e0 = -model.ee / ((ret.a * ret.te).exp() * ret.sin_wg_te);
        ret
    }

    /// Magnitude of the glottal-flow-derivative spectrum at the given frequencies (Hz).
    ///
    /// Ported from ciglet's `cig_lfmodel_spectrum` (Doval & d'Alessandro 1997).
    /// Returns an empty Vec when `freq` is empty.
    pub fn spectrum(model: LfModelParams, freq: &[f64]) -> Vec<f64> {
        let p = Self::param_from_model(model);
        let (e, a, wg, e0) = (p.e, p.a, p.wg, p.e0);
        let (sin_wg_te, cos_wg_te) = (p.sin_wg_te, p.cos_wg_te);
        let (te, ta, t0) = (p.te, p.ta, p.t0);
        let e1e_ta = e * (1.0 - e * ta);

        let mut magn = Vec::with_capacity(freq.len());
        for &f in freq {
            let omega = 2.0 * PI * f / p.scale;
            // asubipif = a - i*Omega
            let (asub_re, asub_im) = (a, -omega);

            // P1 = E0 / (asubipif^2 + wg^2)
            let den_re = asub_re * asub_re - asub_im * asub_im + wg * wg;
            let den_im = 2.0 * asub_re * asub_im;
            let den_norm = den_re * den_re + den_im * den_im;
            let (p1_re, p1_im) = if den_norm > 0.0 {
                (e0 * den_re / den_norm, -e0 * den_im / den_norm)
            } else {
                (0.0, 0.0)
            };

            // P2 = wg + exp(asubipif*Te) * (asubipif*sin_wgTe - wg*cos_wgTe)
            let (exp_re, exp_im) = exp_complex(asub_re * te, asub_im * te);
            let inner_re = asub_re * sin_wg_te - wg * cos_wg_te;
            let inner_im = asub_im * sin_wg_te;
            let mul_re = exp_re * inner_re - exp_im * inner_im;
            let mul_im = exp_re * inner_im + exp_im * inner_re;
            let (p2_re, p2_im) = (wg + mul_re, mul_im);

            // P3 = Ee * exp(-i*Omega*Te) / (i*e*Ta*Omega * (e + i*Omega))
            let (num_re, num_im) = exp_complex(0.0, -omega * te);
            let num_re = model.ee * num_re;
            let num_im = model.ee * num_im;
            // Denominators d1 = i*e*Ta*Omega, d2 = e + i*Omega
            let (d1_re, d1_im) = (0.0, e * ta * omega);
            let (d2_re, d2_im) = (e, omega);
            let den_re = d1_re * d2_re - d1_im * d2_im;
            let den_im = d1_re * d2_im + d1_im * d2_re;
            let den_norm = den_re * den_re + den_im * den_im;
            let (p3_re, p3_im) = if den_norm > 0.0 {
                (
                    (num_re * den_re + num_im * den_im) / den_norm,
                    (num_im * den_re - num_re * den_im) / den_norm,
                )
            } else {
                (0.0, 0.0)
            };

            // P4
            let (p4_re, p4_im) = if e1e_ta < 1.0 {
                // Numerically stable approximation
                (0.0, -e * ta * omega)
            } else {
                let (x_re, x_im) = exp_complex(0.0, -omega * (t0 - te));
                let one_minus = (1.0 - x_re, -x_im);
                (e1e_ta * one_minus.0, e1e_ta * one_minus.1 - e * ta * omega)
            };

            // G = P1*P2 + P3*P4
            let g_re = p1_re * p2_re - p1_im * p2_im + p3_re * p4_re - p3_im * p4_im;
            let g_im = p1_re * p2_im + p1_im * p2_re + p3_re * p4_im + p3_im * p4_re;
            let m = (g_re * g_re + g_im * g_im).sqrt();
            magn.push(if m.is_nan() { 0.0 } else { m });
        }
        magn
    }
}

/// exp(re + i*im) → (re, im).
#[inline]
fn exp_complex(re: f64, im: f64) -> (f64, f64) {
    let e = re.exp();
    (e * im.cos(), e * im.sin())
}

/// Brent root finding (`FZero` in the original, ported from a scipy-style implementation).
///
/// Falls back to the midpoint when the endpoints have the same sign (original behavior).
fn fzero<F: Fn(f64) -> f64>(func: F, xmin: f64, xmax: f64) -> f64 {
    const EPS: f64 = 1e-8;
    let (mut a, mut b) = (xmin, xmax);
    let mut fa = func(a);
    let mut fb = func(b);
    if fa * fb >= 0.0 {
        return (a + b) / 2.0;
    }
    let mut c;
    let mut fc;
    if fa.abs() < fb.abs() {
        std::mem::swap(&mut a, &mut b);
        std::mem::swap(&mut fa, &mut fb);
        c = a;
        fc = fa;
    } else {
        c = a;
        fc = fa;
    }
    let mut d = 0.0;
    let mut mflag = true;
    while fb.abs() > EPS && (a - b).abs() > EPS {
        let s = if fa != fc && fb != fc {
            // Inverse quadratic interpolation
            a * fb * fc / (fa - fb) / (fa - fc)
                + b * fa * fc / (fb - fa) / (fb - fc)
                + c * fa * fb / (fc - fa) / (fc - fb)
        } else {
            // Secant
            b - fb * (b - a) / (fb - fa)
        };
        let cond = (s < (3.0 * a + b) / 4.0 || s > b)
            || (mflag && (s - b).abs() >= (b - c).abs() * 0.5)
            || (!mflag && (s - b).abs() >= (c - d).abs() * 0.5)
            || (mflag && (b - c).abs() < EPS)
            || (!mflag && (c - d).abs() < EPS);
        let s = if cond {
            let s = (a + b) / 2.0;
            if s == b || s == a {
                break; // precision limit reached
            }
            mflag = true;
            s
        } else {
            mflag = false;
            s
        };
        let fs = func(s);
        d = c;
        c = b;
        fc = fb;
        if fa * fs < 0.0 {
            b = s;
            fb = fs;
        } else {
            a = s;
            fa = fs;
        }
        if fa.abs() < fb.abs() {
            std::mem::swap(&mut a, &mut b);
            std::mem::swap(&mut fa, &mut fb);
        }
    }
    b
}

// ─── Rd fitting and gain ──────────────────────────────────────────────────────

/// Glottal-source shape parameter Rd: fitted from harmonic amplitudes, and gives the
/// per-harmonic gain when Rd moves.
///
/// Smaller Rd → faster glottal closure → stronger highs ("tighter, brighter").
/// The first harmonic is the reference point: edits keep it fixed and reshape the rest.
pub struct GlottalRd;

impl GlottalRd {
    pub const MIN_RD: f64 = 0.02;
    pub const MAX_RD: f64 = 3.0;
    /// Highest harmonic frequency considered when fitting (Hz).
    pub const MAX_FIT_HZ: f64 = 8000.0;
    const MAX_FIT_HARMONICS: usize = 80;
    const GRID_SIZE: usize = 64;
    const LIP_RADIUS_CM: f64 = 1.5;

    /// Harmonic power shape per grid Rd (`FlowShape^2`, length `MAX_FIT_HARMONICS`).
    ///
    /// Process-wide constant because it does not depend on the input, while `fit` runs per
    /// frame (see the docs page). `OnceLock` rather than `const`: it needs float math.
    fn flow_power_table() -> &'static [Vec<f64>] {
        static TABLE: std::sync::OnceLock<Vec<Vec<f64>>> = std::sync::OnceLock::new();
        TABLE.get_or_init(|| {
            Self::grid()
                .iter()
                .map(|&rd| {
                    Self::flow_shape(rd, 200.0, Self::MAX_FIT_HARMONICS)
                        .into_iter()
                        .map(|v| v * v)
                        .collect()
                })
                .collect()
        })
    }

    fn grid() -> [f64; Self::GRID_SIZE] {
        let mut g = [0.0f64; Self::GRID_SIZE];
        for (i, v) in g.iter_mut().enumerate() {
            *v = Self::MIN_RD
                + (Self::MAX_RD - Self::MIN_RD) * i as f64 / (Self::GRID_SIZE - 1) as f64;
        }
        g
    }

    /// Rd for a tension in -100..100: +100 halves Rd, -100 doubles it.
    pub fn tense_rd(rd: f64, tension: f64) -> f64 {
        (rd * 2.0f64.powf(-tension / 100.0)).clamp(Self::MIN_RD, Self::MAX_RD)
    }

    /// Glottal-flow magnitude (LF derivative spectrum divided by frequency) on harmonics 1..n
    /// of f0, normalized by the first harmonic.
    ///
    /// Per harmonic number the LF shape does not depend on f0 (below the model's 800 Hz limit),
    /// so fitting can use a single f0.
    pub fn flow_shape(rd: f64, f0: f64, n: usize) -> Vec<f64> {
        if n == 0 {
            return Vec::new();
        }
        let freq: Vec<f64> = (0..n).map(|k| (k + 1) as f64 * f0).collect();
        let shape = LfModel::spectrum(LfModel::from_rd(rd, 1.0 / f0, 1.0), &freq);
        let first = shape.first().copied().unwrap_or(0.0);
        shape
            .iter()
            .enumerate()
            .map(|(k, &v)| {
                if first > 0.0 {
                    v / (k + 1) as f64 / first
                } else {
                    1.0
                }
            })
            .collect()
    }

    /// Piston lip-radiation gain: `|j w L R / (R + j w L)|`.
    ///
    /// `R` / `L` are the radiation resistance and inductance for the lip radius.
    pub fn lip_gain(hz: f64) -> f64 {
        let r = 128.0 / (9.0 * PI * PI);
        let l = 8.0 * Self::LIP_RADIUS_CM / 100.0 / (3.0 * PI * 340.0);
        let w = 2.0 * PI * hz;
        let wl = w * l;
        wl * r / (r * r + wl * wl).sqrt()
    }

    /// Fits Rd from harmonic amplitudes.
    ///
    /// 1. Divide out lip radiation per harmonic and convert to the power domain;
    /// 2. Compare on the 64-point Rd grid with the Itakura-Saito distance (power domain); the
    ///    model gain is fixed by the first harmonic;
    /// 3. Refine around the best grid point with a parabola.
    ///
    /// Returns 1.0 with fewer than 2 harmonics (cannot fit), and also for empty `amplitudes`.
    pub fn fit(amplitudes: &[f64], f0: f64) -> f64 {
        let n = amplitudes.len().min(Self::MAX_FIT_HARMONICS);
        if n < 2 || !(f0 > 0.0) {
            return 1.0;
        }
        let mut power = vec![0.0f64; n];
        for k in 0..n {
            let a = amplitudes[k] / Self::lip_gain((k + 1) as f64 * f0);
            power[k] = a * a + 1e-20;
        }

        // Process-wide constant table (computed once), not rebuilt per frame.
        let shapes = Self::flow_power_table();

        let mut distance = vec![0.0f64; Self::GRID_SIZE];
        for (g, model) in shapes.iter().enumerate() {
            let gain = if model[0] > 0.0 {
                power[0] / model[0]
            } else {
                0.0
            };
            let mut sum = 0.0;
            for k in 0..n {
                let denom = model[k] * gain + 1e-30;
                let ratio = power[k] / denom;
                if ratio > 0.0 && ratio.is_finite() {
                    sum += ratio - ratio.ln() - 1.0;
                }
            }
            distance[g] = sum / n as f64;
        }

        let mut best = 0usize;
        for g in 1..Self::GRID_SIZE {
            if distance[g] < distance[best] {
                best = g;
            }
        }
        let mut index = best as f64;
        if best > 0 && best < Self::GRID_SIZE - 1 {
            let (y0, y1, y2) = (distance[best - 1], distance[best], distance[best + 1]);
            let curvature = y0 - 2.0 * y1 + y2;
            if curvature > 0.0 {
                index = best as f64 + (0.5 * (y0 - y2) / curvature).clamp(-0.5, 0.5);
            }
        }
        Self::MIN_RD + (Self::MAX_RD - Self::MIN_RD) * index / (Self::GRID_SIZE - 1) as f64
    }

    /// Rd track smoothing: unvoiced frames are filled from the nearest voiced ones (linear
    /// interpolation), then a moving average is applied.
    ///
    /// All 1.0 when nothing is voiced. With `window <= 1` only the fill is done.
    pub fn smooth(rd: &[f64], voiced: &[bool], window: usize) -> Vec<f64> {
        let n = rd.len();
        if n == 0 {
            return Vec::new();
        }
        let known: Vec<usize> = (0..n.min(voiced.len())).filter(|&i| voiced[i]).collect();
        let mut filled = vec![0.0f64; n];
        if known.is_empty() {
            filled.fill(1.0);
            return filled;
        }
        let mut j = 0usize;
        for i in 0..n {
            while j + 1 < known.len() && known[j + 1] <= i {
                j += 1;
            }
            if i <= known[0] {
                filled[i] = rd[known[0]];
            } else if i >= known[known.len() - 1] {
                filled[i] = rd[known[known.len() - 1]];
            } else {
                let (a, b) = (known[j], known[j + 1]);
                filled[i] = rd[a] + (rd[b] - rd[a]) * (i - a) as f64 / (b - a) as f64;
            }
        }
        if window <= 1 {
            return filled;
        }
        let mut smoothed = vec![0.0f64; n];
        let half = window / 2;
        for i in 0..n {
            let mut sum = 0.0;
            for w in 0..window {
                let idx = (i as isize + w as isize - half as isize).clamp(0, n as isize - 1);
                sum += filled[idx as usize];
            }
            smoothed[i] = sum / window as f64;
        }
        smoothed
    }

    /// Amplitude gain on harmonics 1..n of f0 as Rd goes from `rd` to `rd2` (first harmonic is 1).
    pub fn gains(rd: f64, rd2: f64, f0: f64, n: usize) -> Vec<f64> {
        let from = Self::flow_shape(rd, f0, n);
        let to = Self::flow_shape(rd2, f0, n);
        (0..n)
            .map(|k| if from[k] > 0.0 { to[k] / from[k] } else { 1.0 })
            .collect()
    }

    /// Interpolates the gain at an arbitrary frequency from f0's per-harmonic gains.
    ///
    /// Log-linear between harmonics; 1 below the first harmonic; last value above the last one.
    pub fn gain_at(gains: &[f64], f0: f64, hz: f64) -> f64 {
        if gains.is_empty() || !(f0 > 0.0) {
            return 1.0;
        }
        let k = hz / f0 - 1.0;
        if k <= 0.0 {
            return 1.0;
        }
        if k >= (gains.len() - 1) as f64 {
            return gains[gains.len() - 1];
        }
        let i = k.floor() as usize;
        let t = k - i as f64;
        let a = gains[i].max(1e-9).ln();
        let b = gains[i + 1].max(1e-9).ln();
        (a * (1.0 - t) + b * t).exp()
    }
}

#[cfg(test)]
mod tests;
