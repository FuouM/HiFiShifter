//! Construction and protection logic of the formant correction filter.
//!
//! Design notes: docs/backend/hifishifter-kernel/formant_morph/correction.md

use super::track::all_pole_mag_db;

// -- Protection constants -----------------------------------------------------------

/// Limit of the H magnitude ratio (dB): maximum boost/cut at a single point.
pub const H_LIMIT_DB: f32 = 24.0;
/// H is untrustworthy above the model's Nyquist; width (Hz) of the transition band that decays
/// to 0 dB.
const MODEL_FADE_HZ: f32 = 500.0;
pub const GATE_ATTACK_SEC: f32 = 0.03;
pub const GATE_RELEASE_SEC: f32 = 0.08;
/// Minimum/maximum gain of per-frame RMS alignment.
pub const RMS_MATCH_MIN: f32 = 0.5;
pub const RMS_MATCH_MAX: f32 = 2.0;
const SOFT_KNEE: f32 = 0.85;

/// Pole shift: f' = f + (target - f)*strength. strength is in [0,1]; the result is clamped to
/// (0, sr/2) as a guard.
pub fn moved_pole_freq(current_hz: f32, target_hz: f32, strength: f32) -> f32 {
    let strength = strength.clamp(0.0, 1.0);
    let moved = current_hz + (target_hz - current_hz) * strength;
    // The documented guard: limit the shifted result back into the audible (0, sr/2). Upstream
    // usually clamps already; this guards NaN / out-of-range input (e.g. parameters passed
    // straight from an old project file).
    if !moved.is_finite() || moved <= 0.0 {
        return current_hz.max(1.0);
    }
    moved
}

/// First-order smoother of the voicing weight (non-linear attack/release).
#[derive(Debug, Clone)]
pub struct VoicingGate {
    state: f32,
}

impl Default for VoicingGate {
    fn default() -> Self {
        Self::new()
    }
}

impl VoicingGate {
    pub fn new() -> Self {
        VoicingGate { state: 0.0 }
    }

    /// Advances one frame: `raw` is this frame's instantaneous voicing decision (0/1 or
    /// fractional); rising uses attack, falling uses release; the output is clamped to [0,1].
    pub fn advance(&mut self, raw: f32, dt_sec: f32) -> f32 {
        let raw = raw.clamp(0.0, 1.0);
        let dt = dt_sec.max(1.0e-4);
        let tau = if raw >= self.state {
            GATE_ATTACK_SEC
        } else {
            GATE_RELEASE_SEC
        };
        let alpha = (dt / tau).clamp(0.0, 1.0);
        self.state += (raw - self.state) * alpha;
        self.state
    }
}

/// Computes the magnitude ratio H(k) in dB, with bins covering [0, fft_size/2].
/// 1. Bin k is real frequency f = k*stft_sr/fft_size; the LPC coefficients were fitted in the
///    **analysis domain** (rate `model_rate`), so evaluation must use w = 2*pi*f/model_rate.
///    Normalizing by the STFT rate maps poles to (stft_sr/model_rate) times their frequency (the
///    direct cause of the old "cannot move" bug).
/// 2. H_db = 20*log10(|A_orig| / |A_target|), clamped to +-H_LIMIT_DB.
/// 3. The LPC model is trustworthy only below `model_rate`/2; above it H decays to 0 dB with a
///    cosine (transition band MODEL_FADE_HZ), so extrapolation noise does not pollute the highs.
///
/// Parameters: `coeffs_orig` / `coeffs_target` are a[1..=p] in the analysis convention (fitted in
/// the analysis domain); `stft_sr` is the STFT-domain rate (decides the bin -> real frequency
/// map); `model_rate` is the LPC analysis-domain rate (decides the coefficients' normalized axis).
pub fn h_ratio_db(
    coeffs_orig: &[f32],
    coeffs_target: &[f32],
    fft_size: usize,
    stft_sr: f32,
    model_rate: f32,
) -> Vec<f32> {
    let half = fft_size / 2 + 1;
    let mut out = vec![0.0_f32; half];
    if stft_sr <= 0.0 || model_rate <= 0.0 || fft_size < 2 {
        return out;
    }
    let model_nyq = (model_rate / 2.0).min(stft_sr / 2.0);
    let ramp_lo = (model_nyq - MODEL_FADE_HZ).max(0.0);
    for (k, slot) in out.iter_mut().enumerate() {
        let f = k as f32 * stft_sr / fft_size as f32;
        let db = all_pole_mag_db(coeffs_orig, f, model_rate)
            - all_pole_mag_db(coeffs_target, f, model_rate);
        let fade = if f >= model_nyq {
            0.0
        } else if f > ramp_lo {
            let t = 1.0 - (f - ramp_lo) / (model_nyq - ramp_lo).max(1.0);
            0.5 - 0.5 * (std::f32::consts::PI * t).cos()
        } else {
            1.0
        };
        *slot = (db * fade).clamp(-H_LIMIT_DB, H_LIMIT_DB);
    }
    out
}

/// Per-frame RMS alignment: scales the RMS of `wet` to match `dry` (gain clamped to 0.5-2.0).
pub fn match_frame_energy(dry: &[f32], wet: &mut [f32]) {
    let n = dry.len().min(wet.len());
    if n == 0 {
        return;
    }
    let rms = |x: &[f32]| -> f32 { (x.iter().map(|s| s * s).sum::<f32>() / n as f32).sqrt() };
    let dry_rms = rms(&dry[..n]).max(1.0e-9);
    let wet_rms = rms(&wet[..n]).max(1.0e-9);
    let gain = (dry_rms / wet_rms).clamp(RMS_MATCH_MIN, RMS_MATCH_MAX);
    if (gain - 1.0).abs() > 1.0e-6 {
        for s in wet.iter_mut().take(n) {
            *s *= gain;
        }
    }
}

/// Output protection: overall peak <= input peak x 1.6, then tanh soft limiting of samples above
/// the knee. Soft knee: |x| <= SOFT_KNEE passes linearly; above it
/// f(x) = k + (1-k)*tanh((|x|-k)/(1-k)), slope-continuous at the knee and asymptotic to 1.0.
pub fn soft_limit(out: &mut [f32], input: &[f32]) {
    // 1. Overall peak protection
    let in_peak = input
        .iter()
        .fold(0.0_f32, |p, s| p.max(s.abs()))
        .max(1.0e-6);
    let out_peak = out.iter().fold(0.0_f32, |p, s| p.max(s.abs())).max(1.0e-6);
    let limit = in_peak * super::OUTPUT_PEAK_RATIO_LIMIT;
    if out_peak > limit {
        let gain = limit / out_peak;
        for s in out.iter_mut() {
            *s *= gain;
        }
    }
    // 2. Soft-knee limiting
    for s in out.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
            continue;
        }
        let mag = s.abs();
        if mag > SOFT_KNEE {
            let shaped =
                SOFT_KNEE + (1.0 - SOFT_KNEE) * ((mag - SOFT_KNEE) / (1.0 - SOFT_KNEE)).tanh();
            *s = s.signum() * shaped;
        }
    }
}

#[cfg(test)]
mod tests;
