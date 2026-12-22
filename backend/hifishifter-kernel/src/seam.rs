//! Seam tools for chunked rendering: crossfade windows, weighted overlap-add, boundary tails and
//! non-finite sanitising. The single implementation shared by all vocoder chains.
//!
//! Design notes: docs/backend/hifishifter-kernel/seam.md

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FadeShape {
    /// Equal power (`sin`/`cos`); use with [`normalize_by_wsum`].
    EqualPower,
    /// Linear complementary (`t`/`1-t`); kept for compatibility with the mel-stretch path.
    Linear,
}

/// Writes one chunk window into `out` (length `len`): a trapezoid with `fade_in` rising and
/// `fade_out` falling samples (0 for the first/last chunk). Fades shrink proportionally if they
/// exceed `len`. `t = (i + 0.5) / n` keeps neighbouring weights summing to exactly 1.
pub fn chunk_window(
    len: usize,
    fade_in: usize,
    fade_out: usize,
    shape: FadeShape,
    out: &mut Vec<f32>,
) {
    out.clear();
    out.resize(len, 1.0);
    if len == 0 {
        return;
    }

    // Shrink so the fades never overlap and stay strictly complementary.
    let (mut fi, mut fo) = (fade_in.min(len), fade_out.min(len));
    if fi + fo > len {
        let total = fi + fo;
        fi = (fi * len).div_ceil(total).min(len);
        fo = len - fi;
    }

    for i in 0..fi {
        let t = (i as f32 + 0.5) / fi as f32;
        out[i] = ramp(t, shape, true);
    }
    for i in 0..fo {
        let t = (i as f32 + 0.5) / fo as f32;
        let idx = len - fo + i;
        out[idx] = ramp(t, shape, false);
    }
}

#[inline]
fn ramp(t: f32, shape: FadeShape, rising: bool) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match shape {
        FadeShape::EqualPower => {
            let angle = t * std::f32::consts::FRAC_PI_2;
            if rising {
                angle.sin()
            } else {
                angle.cos()
            }
        }
        FadeShape::Linear => {
            if rising {
                t
            } else {
                1.0 - t
            }
        }
    }
}

/// Adds the windowed `seg` into `out` / `wsum` at `offset` (out-of-range parts are truncated);
/// accumulates instead of overwriting so neighbouring chunks both contribute.
pub fn overlap_add(out: &mut [f32], wsum: &mut [f32], offset: usize, seg: &[f32], win: &[f32]) {
    let n = seg.len().min(win.len());
    for i in 0..n {
        let dst = offset + i;
        if dst >= out.len() {
            break;
        }
        let w = win[i];
        out[dst] += seg[i] * w;
        wsum[dst] += w;
    }
}

/// Normalises `out` into a weighted average by `wsum`; near-zero `wsum` (a hole) becomes 0.
pub fn normalize_by_wsum(out: &mut [f32], wsum: &[f32]) {
    for (o, &w) in out.iter_mut().zip(wsum.iter()) {
        if w > 1e-6 {
            *o /= w;
        } else {
            *o = 0.0;
        }
    }
}

/// Twice the model hop at the target sample rate: the tail ramp length (mel tail loss + rounding).
pub fn tail_ramp_samples(hop: usize, model_sr: u32, out_sr: u32) -> usize {
    let hop_out = (hop as u64)
        .saturating_mul(out_sr.max(1) as u64)
        .div_ceil(model_sr.max(1) as u64) as usize;
    hop_out.saturating_mul(2)
}

/// Aligns the output length to `target_len`, ramping the content end to about 0 at the
/// truncate/zero-pad boundary. The single tail-alignment implementation.
pub fn smooth_tail_then_align(out: &mut Vec<f32>, target_len: usize, ramp: usize) {
    if out.len() > target_len {
        let start = target_len.saturating_sub(ramp);
        let n = target_len.saturating_sub(start);
        if n >= 2 {
            for i in start..target_len {
                let k = (target_len - i) as f32 / n as f32;
                out[i] *= k;
            }
        }
        out.truncate(target_len);
    } else if out.len() < target_len {
        let start = out.len().saturating_sub(ramp);
        let n = out.len().saturating_sub(start);
        if n >= 2 {
            for i in start..out.len() {
                let k = (out.len() - i) as f32 / n as f32;
                out[i] *= k;
            }
        }
        out.resize(target_len, 0.0);
    }
}

/// Sanitises NaN / +-Inf to 0 in place and clamps to `[-1, 1]` (`f32::clamp` passes NaN through,
/// and one NaN at the device is a full-scale pop).
pub fn sanitize_finite_in_place(buf: &mut [f32]) {
    for v in buf.iter_mut() {
        if !v.is_finite() {
            *v = 0.0;
        } else {
            *v = v.clamp(-1.0, 1.0);
        }
    }
}

/// Smooths a 0/1 gate in place into a ramp gain with a centred moving average, so the gain depends
/// only on position (same for any chunk). No-op for `ramp < 2`.
pub fn smooth_binary_gate(gate: &mut [f32], ramp: usize) {
    let mut prefix = Vec::new();
    smooth_binary_gate_with_prefix(gate, ramp, &mut prefix);
}

/// Reusable form of [`smooth_binary_gate`] with a caller-provided prefix-sum buffer.
pub fn smooth_binary_gate_with_prefix(gate: &mut [f32], ramp: usize, prefix: &mut Vec<f32>) {
    let n = gate.len();
    if ramp < 2 || n == 0 {
        return;
    }
    let half = ramp / 2;
    let tail = ramp - half;

    prefix.clear();
    prefix.reserve(n + 1);
    prefix.push(0.0f32);
    let mut acc = 0.0f32;
    for &g in gate.iter() {
        acc += g;
        prefix.push(acc);
    }

    for i in 0..n {
        let lo = i.saturating_sub(half);
        let hi = (i + tail).min(n);
        let count = hi - lo;
        if count > 0 {
            gate[i] = (prefix[hi] - prefix[lo]) / count as f32;
        }
    }
}

#[cfg(test)]
mod tests;
