//! LPC analysis and pole (formant) parameterization.
//!
//! Design notes: docs/backend/hifishifter-kernel/formant_morph/lpc.md

use num_complex::Complex32;

/// Iteration cap of root finding (polynomial order).
const ROOT_ITERATIONS: usize = 100;
/// Root-finding convergence threshold (root displacement).
const ROOT_EPSILON: f32 = 1.0e-8;
/// Imaginary-part threshold (relative to radius) below which a root counts as real.
const REAL_ROOT_IMAG_EPS: f32 = 1.0e-4;

/// Physical parameters of one conjugate pole pair (positive imaginary side).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pole {
    pub freq_hz: f32,
    /// Approximate 3 dB bandwidth (Hz).
    pub bandwidth_hz: f32,
    pub radius: f32,
}

/// All poles decomposed from one frame of signal.
#[derive(Debug, Clone, Default)]
pub struct FramePoles {
    /// Conjugate pole pairs (positive imaginary side), ascending by frequency.
    pub pairs: Vec<Pole>,
    pub real_roots: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct FrameLpc {
    /// LPC coefficients (ascending power, a[0] = 1 implicit, so a[1..=order] is returned).
    pub coeffs: Vec<f32>,
    /// Residual energy / signal energy (0..1]; smaller means a better all-pole fit (voiced trait).
    pub residual_ratio: f32,
}

/// Autocorrelation of a frame (orders 0..=order, biased estimate). Returns `None` for too-low
/// frame energy (silence), non-finite values or an order above the frame length.
pub fn autocorrelation(frame: &[f32], order: usize) -> Option<Vec<f32>> {
    if order == 0 || frame.len() <= order {
        return None;
    }
    let mut energy = 0.0_f32;
    for &s in frame {
        if !s.is_finite() {
            return None;
        }
        energy += s * s;
    }
    if energy < 1.0e-10 {
        return None;
    }
    let mut ac = vec![0.0_f32; order + 1];
    let inv_len = 1.0 / frame.len() as f32;
    for (lag, slot) in ac.iter_mut().enumerate() {
        let mut sum = 0.0_f32;
        for i in lag..frame.len() {
            sum += frame[i] * frame[i - lag];
        }
        *slot = sum * inv_len;
    }
    Some(ac)
}

/// Levinson-Durbin recursion for the LPC coefficients. Convention: A(z) = 1 + a1*z^-1 + ... +
/// ap*z^-n, residual e[n] = x[n] + sum a_k*x[n-k]. `ac` is the autocorrelation of orders
/// 0..=order. Returns `None` for too-low energy, an out-of-range reflection coefficient
/// (|k| >= 1, unstable model) or a non-finite value.
pub fn levinson_durbin(ac: &[f32], order: usize) -> Option<FrameLpc> {
    if order == 0 || ac.len() < order + 1 {
        return None;
    }
    if !ac.iter().all(|c| c.is_finite()) || ac[0] <= 1.0e-12 {
        return None;
    }
    let mut a = vec![0.0_f32; order + 1]; // a[1..=order]; a[0] is always 1 (implicit)
    let mut error = ac[0];
    for i in 1..=order {
        // Normal equations sum_k a_k*ac[i-k] = -ac[i] => reflection coefficient
        // k_i = -(ac[i] + sum_j a_j*ac[i-j]) / E_{i-1}
        let mut acc = ac[i];
        for j in 1..i {
            acc += a[j] * ac[i - j];
        }
        if !acc.is_finite() || !error.is_finite() || error <= 1.0e-12 {
            return None;
        }
        let k = -acc / error;
        if !k.is_finite() || k.abs() >= 1.0 {
            return None;
        }
        // In-place update needs the old values: a_new[j] = a[j] + k*a[i-j]
        let prev = a.clone();
        for j in 1..i {
            a[j] = prev[j] + k * prev[i - j];
        }
        a[i] = k;
        error *= 1.0 - k * k;
    }
    Some(FrameLpc {
        coeffs: a[1..=order].to_vec(),
        residual_ratio: (error / ac[0]).clamp(1.0e-6, 1.0),
    })
}

/// Builds the monic ascending-power coefficients (for poly_roots) from LPC coefficients a[1..=p]:
/// multiplying A(z) = 1 + a1*z^-1 + ... + ap*z^-p by z^p gives A'(z) = z^p + a1*z^(p-1) + ... + ap,
/// whose ascending coefficients are [ap, ..., a1, 1].
pub fn coeffs_to_monic(a: &[f32]) -> Vec<f32> {
    let mut c: Vec<f32> = a.iter().rev().copied().collect();
    c.push(1.0);
    c
}

/// Durand-Kerner: finds all complex roots of a monic polynomial. `coeffs` are ascending-power
/// with the highest coefficient 1. The iteration runs in f64: a 12th-order LPC polynomial in f32
/// diverges to non-finite values through root-cluster collisions. Returns `None` for a degenerate
/// polynomial / divergence / a non-finite root.
pub fn poly_roots(coeffs: &[f32]) -> Option<Vec<Complex32>> {
    if coeffs.len() < 2 {
        return None;
    }
    let n = coeffs.len() - 1;
    if !coeffs.iter().all(|c| c.is_finite()) || (coeffs[n] - 1.0).abs() > 1.0e-6 {
        return None;
    }
    let c64: Vec<f64> = coeffs.iter().map(|&c| c as f64).collect();

    // Initial values: (0.4 + 0.9i)^k, spread angles, modulus ~0.985^k
    let init = num_complex::Complex64::new(0.4, 0.9);
    let mut z: Vec<num_complex::Complex64> = Vec::with_capacity(n);
    let mut cur = num_complex::Complex64::new(1.0, 0.0);
    for _ in 0..n {
        z.push(cur);
        cur *= init;
    }

    for _ in 0..ROOT_ITERATIONS {
        let mut max_delta = 0.0_f64;
        let mut next = z.clone();
        for i in 0..n {
            let p = eval_poly_f64(&c64, z[i]);
            let mut denom = num_complex::Complex64::new(1.0, 0.0);
            for j in 0..n {
                if j != i {
                    denom *= z[i] - z[j];
                }
            }
            if denom.norm() < 1.0e-30 {
                continue;
            }
            let delta = p / denom;
            if !delta.is_finite() {
                return None;
            }
            next[i] = z[i] - delta;
            max_delta = max_delta.max(delta.norm());
        }
        z = next;
        if max_delta < ROOT_EPSILON as f64 {
            break;
        }
    }

    if z.iter().any(|c| !c.is_finite()) {
        return None;
    }
    Some(
        z.into_iter()
            .map(|c| Complex32::new(c.re as f32, c.im as f32))
            .collect(),
    )
}

/// Horner evaluation of ascending-power coefficients (f64 inside): p(z) = c0 + c1*z + ... + cn*z^n.
fn eval_poly_f64(coeffs: &[f64], z: num_complex::Complex64) -> num_complex::Complex64 {
    let mut acc = num_complex::Complex64::new(*coeffs.last().unwrap_or(&0.0), 0.0);
    for &c in coeffs.iter().rev().skip(1) {
        acc = acc * z + num_complex::Complex64::new(c, 0.0);
    }
    acc
}

/// Classifies complex roots into conjugate pole pairs (positive imaginary side) and real roots.
/// Roots with |z| >= 1 (unstable poles, from ill-conditioned frames) are dropped; roots with
/// |imag| < 1e-4 go to the real roots; pairs are ascending by frequency.
pub fn roots_to_poles(roots: &[Complex32], sr: f32) -> FramePoles {
    if sr <= 0.0 {
        return FramePoles::default();
    }
    let mut pairs: Vec<Pole> = Vec::new();
    let mut real_roots: Vec<f32> = Vec::new();
    for z in roots {
        if !z.is_finite() || z.norm() >= 1.0 {
            continue;
        }
        if z.im.abs() < REAL_ROOT_IMAG_EPS {
            real_roots.push(z.re);
            continue;
        }
        if z.im <= 0.0 {
            continue; // positive imaginary side only; a conjugate pair is not counted twice
        }
        let freq = z.arg() * sr / (2.0 * std::f32::consts::PI);
        let bandwidth = -z.norm().ln() * sr / std::f32::consts::PI;
        pairs.push(Pole {
            freq_hz: freq,
            bandwidth_hz: bandwidth,
            radius: z.norm(),
        });
    }
    pairs.sort_by(|a, b| {
        a.freq_hz
            .partial_cmp(&b.freq_hz)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    FramePoles { pairs, real_roots }
}

/// Rebuilds the polynomial coefficients from (possibly shifted) poles: a monic ascending-power
/// polynomial in z (constant term first, highest coefficient 1) whose roots are the poles,
/// matching the input convention of poly_roots; evaluating it on the unit circle e^{-jw} gives
/// the magnitude of A(e^{-jw}) (off by a z^p phase factor; magnitude unchanged). Rule: radius is
/// clamped to 0.9995 so the all-pole filter is stable; bandwidth has a 1 Hz floor to avoid r=1.
pub fn poles_to_coeffs(pairs: &[Pole], real_roots: &[f32], sr: f32) -> Vec<f32> {
    if sr <= 0.0 {
        return vec![1.0];
    }
    let mut poly: Vec<f32> = vec![1.0];
    for pair in pairs {
        let bandwidth = pair.bandwidth_hz.max(1.0);
        let radius = (-(std::f32::consts::PI * bandwidth) / sr).exp().min(0.9995);
        let theta = 2.0 * std::f32::consts::PI * pair.freq_hz / sr;
        // Conjugate-pair factor: (z - re^{i*theta})(z - re^{-i*theta})
        //   = z^2 - 2r*cos(theta)*z + r^2
        poly = poly_mul(&poly, &[radius * radius, -2.0 * radius * theta.cos(), 1.0]);
    }
    for &x in real_roots {
        let x = x.clamp(-0.9995, 0.9995);
        // Real-root factor: (z - x)
        poly = poly_mul(&poly, &[-x, 1.0]);
    }
    poly
}

fn poly_mul(a: &[f32], b: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0_f32; a.len() + b.len() - 1];
    for (i, &x) in a.iter().enumerate() {
        for (j, &y) in b.iter().enumerate() {
            out[i + j] += x * y;
        }
    }
    out
}

/// Pre-emphasis coefficient (first-order high-pass; cancels source spectral tilt and improves
/// pole localization accuracy).
pub const PREEMPHASIS: f32 = 0.97;

/// Full single-frame analysis: pre-emphasis -> Hann window -> autocorrelation -> Levinson-Durbin.
/// Note the returned coefficients model the **pre-emphasized** signal: when building the
/// correction filter, the caller must add the factor (1 - PREEMPHASIS*z^-1) to both numerator and
/// denominator so the zero structure of H = |A_orig/A_target| stays consistent. Returns `None`
/// for too-low frame energy, insufficient data, or a failed fit.
pub fn analyze_frame(frame: &[f32], sr: f32, order: usize) -> Option<FrameLpc> {
    let _ = sr;
    if order < 2 || frame.len() < order * 2 {
        return None;
    }
    let window = hann_window(frame.len());
    let windowed: Vec<f32> = frame
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let pre = if i == 0 {
                s
            } else {
                s - PREEMPHASIS * frame[i - 1]
            };
            pre * window[i]
        })
        .collect();
    let ac = autocorrelation(&windowed, order)?;
    levinson_durbin(&ac, order)
}

pub fn hann_window(len: usize) -> Vec<f32> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let denom = (len - 1) as f32;
    (0..len)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / denom).cos())
        .collect()
}

// -------------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------------
#[cfg(test)]
mod tests;
