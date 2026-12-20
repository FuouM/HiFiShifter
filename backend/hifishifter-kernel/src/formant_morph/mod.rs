//! Clip-level formant morphing (LPC pole shifting + STFT magnitude-ratio filtering).
//!
//! Design notes: docs/backend/hifishifter-kernel/formant_morph/mod.md

pub mod analysis;
mod correction;
mod decimator;
mod lpc;
mod track;

use crate::state::ClipFormantMorph;
use correction::VoicingGate;
use decimator::Decimator;
use lpc::FramePoles;

// ── Shared constants ─────────────────────────────────────────────────────

/// Below this sample rate the input bypasses processing (no reliable F2 under 8 kHz).
const MIN_SAMPLE_RATE: u32 = 8_000;
/// Bypass when the input is too short to fill one analysis frame.
const MIN_INPUT_SAMPLES: usize = 512;
/// Strength below this counts as off (avoids triggering on float noise).
const STRENGTH_EPS: f32 = 1.0e-5;
/// Maximum output-peak gain relative to the input peak.
const OUTPUT_PEAK_RATIO_LIMIT: f32 = 1.6;

/// Target formant-analysis sample rate (actually in_rate/D, see decimator.rs).
const ANALYSIS_TARGET_RATE: f32 = 11_025.0;
/// LPC order: about 2 poles per formant below 5 kHz at ~11 kHz, plus 2 (Praat's recipe).
const LPC_ORDER: usize = 12;
/// Analysis frame length (seconds).
const ANALYSIS_FRAME_SEC: f32 = 0.025;
/// Analysis hop (seconds).
const ANALYSIS_HOP_SEC: f32 = 0.010;

/// Allowed target F1/F2 range; must match the frontend VowelChart coordinate domain exactly.
const TARGET_F1_MIN: f64 = 250.0;
const TARGET_F1_MAX: f64 = 1_000.0;
const TARGET_F2_MIN: f64 = 540.0;
const TARGET_F2_MAX: f64 = 2_600.0;
/// Minimum target F2 − F1 gap (Hz).
const TARGET_MIN_GAP: f64 = 200.0;

// ── Public entry points ─────────────────────────────────────────────────

/// Mono PCM formant morph (public API).
///
/// Returns PCM of the same length as `input`; on failure or when not applicable it returns
/// a copy of the input (callers always get equal-length output). Pipeline: see the docs page.
///
/// - `input`: mono PCM.
/// - `sample_rate`: sample rate in Hz.
/// - `params`: user-specified target F1 / F2 / strength.
pub fn apply_formant_morph_mono(
    input: &[f32],
    sample_rate: u32,
    params: &ClipFormantMorph,
) -> Result<Vec<f32>, String> {
    if !params.enabled || input.is_empty() {
        return Ok(input.to_vec());
    }
    if sample_rate < MIN_SAMPLE_RATE || input.len() < MIN_INPUT_SAMPLES {
        return Ok(input.to_vec());
    }

    let strength = (params.strength as f32).clamp(0.0, 1.0);
    if strength <= STRENGTH_EPS {
        return Ok(input.to_vec());
    }

    let target_f1 = params.target_f1_hz.clamp(TARGET_F1_MIN, TARGET_F1_MAX) as f32;
    // The F2 gap constraint must use the clamped F1: an out-of-range raw F1 (e.g. 2000 Hz
    // from an old project or direct IPC) would push F2 outside the allowed range.
    let target_f2 = params
        .target_f2_hz
        .clamp(TARGET_F2_MIN, TARGET_F2_MAX)
        .max(target_f1 as f64 + TARGET_MIN_GAP) as f32;

    // ── 1. Analysis domain: decimate + per-frame LPC / poles / candidates ──
    let Some(mut decimator) = Decimator::new(sample_rate, ANALYSIS_TARGET_RATE as u32) else {
        return Ok(input.to_vec());
    };
    let analysis_rate = decimator.analysis_rate();
    let analysis = decimator.process(input);
    let frame_len = (analysis_rate * ANALYSIS_FRAME_SEC).round() as usize;
    let hop_a = (analysis_rate * ANALYSIS_HOP_SEC).round() as usize;
    if frame_len < LPC_ORDER * 2 || analysis.len() < frame_len {
        return Ok(input.to_vec());
    }
    let n_frames = (analysis.len() - frame_len) / hop_a + 1;

    let mut candidates: Vec<Option<track::FormantCandidate>> = Vec::with_capacity(n_frames);
    let mut frame_coeffs: Vec<Vec<f32>> = Vec::with_capacity(n_frames);
    let mut frame_poles: Vec<FramePoles> = Vec::with_capacity(n_frames);
    for f in 0..n_frames {
        let start = f * hop_a;
        let frame = &analysis[start..start + frame_len];
        let parsed = lpc::analyze_frame(frame, analysis_rate, LPC_ORDER).and_then(|lpc_res| {
            lpc::poly_roots(&lpc::coeffs_to_monic(&lpc_res.coeffs))
                .map(|roots| (lpc_res, lpc::roots_to_poles(&roots, analysis_rate)))
        });
        match parsed {
            Some((lpc_res, poles)) => {
                let cand = track::select_f1_f2(
                    &poles,
                    &lpc_res.coeffs,
                    analysis_rate,
                    lpc_res.residual_ratio,
                );
                candidates.push(cand);
                frame_coeffs.push(lpc_res.coeffs);
                frame_poles.push(poles);
            }
            None => {
                candidates.push(None);
                frame_coeffs.push(Vec::new());
                frame_poles.push(FramePoles::default());
            }
        }
    }

    // No qualifying formant candidate anywhere: no vowel material, strict passthrough.
    if candidates.iter().all(|c| c.is_none()) {
        return Ok(input.to_vec());
    }

    let mut tracks = track::extract_tracks(&candidates);
    track::smooth_tracks(&mut tracks);

    // ── 2. STFT-domain correction ──────────────────────────────────────
    let fft_size = if sample_rate >= 24_000 { 2_048 } else { 1_024 };
    let hop = fft_size / 4;
    let half = fft_size / 2 + 1;
    let hop_sec = hop as f32 / sample_rate as f32;
    let analysis_dur_sec = analysis.len() as f32 / analysis_rate;

    let analysis_window = hann_window(fft_size);
    let synthesis_window = analysis_window.clone();

    let mut planner = rustfft::FftPlanner::<f32>::new();
    let fft_forward = planner.plan_fft_forward(fft_size);
    let fft_inverse = planner.plan_fft_inverse(fft_size);
    let inv_n = 1.0 / fft_size as f32;

    let pad_left = fft_size - hop;
    let pad_right = fft_size;
    let mut padded = vec![0.0_f32; pad_left + input.len() + pad_right];
    padded[pad_left..pad_left + input.len()].copy_from_slice(input);

    let mut ola = vec![0.0_f32; padded.len()];
    let mut win_sum = vec![0.0_f32; padded.len()];
    let mut frame_buf: Vec<num_complex::Complex32> =
        vec![num_complex::Complex32::new(0.0, 0.0); fft_size];
    let mut gate = VoicingGate::new();
    let tracks_max = (tracks.len() - 1) as f32;
    let mut dry_windowed = vec![0.0_f32; fft_size];
    let mut wet_windowed = vec![0.0_f32; fft_size];

    let mut start = 0usize;
    while start + fft_size <= padded.len() {
        // Take the frame and window it.
        let mut frame_energy = 0.0_f32;
        for i in 0..fft_size {
            let s = padded[start + i] * analysis_window[i];
            frame_buf[i] = num_complex::Complex32::new(s, 0.0);
            frame_energy += s * s;
        }

        // Near-silent frame: OLA the original frame unchanged.
        if frame_energy < 1.0e-10 {
            for i in 0..fft_size {
                ola[start + i] += frame_buf[i].re * synthesis_window[i];
                win_sum[start + i] += synthesis_window[i] * synthesis_window[i];
            }
            start += hop;
            continue;
        }

        // Frame center time → analysis frame index.
        // Units: `start`/`pad_left` are in output samples; divide by `sample_rate` to get
        // seconds before comparing with `analysis_dur_sec`. Clamping first would truncate the
        // sample count to seconds scale, pin `af` at 0 and freeze the filter on frame 0.
        let t_sec = (((start + fft_size / 2) as f32 - pad_left as f32).max(0.0)
            / sample_rate as f32)
            .min(analysis_dur_sec);
        let af_f = (t_sec / ANALYSIS_HOP_SEC).clamp(0.0, tracks_max);
        // Invariant: candidates / frame_coeffs / frame_poles are pushed in lockstep, so all
        // three have equal length. The release-mode guard does not rely on debug_assert; see
        // the `.get()` below.
        debug_assert!(
            !frame_coeffs.is_empty()
                && frame_coeffs.len() == candidates.len()
                && frame_poles.len() == candidates.len(),
            "frame_coeffs/frame_poles must track candidates and stay equal in length"
        );
        let af = (af_f.round() as usize).min(frame_coeffs.len().saturating_sub(1));

        let gate_val = gate.advance(
            track::interpolate_at(&tracks, af_f)
                .map(|t| t.voiced)
                .unwrap_or(0.0),
            hop_sec,
        );

        // Use `.get` rather than `[af]`: if the invariant ever drifts, indexing would panic on
        // the render thread. A miss falls back to the plain-OLA branch (same as gate off).
        let frame_data = candidates
            .get(af)
            .and_then(|cand| cand.as_ref())
            .zip(frame_coeffs.get(af))
            .zip(frame_poles.get(af))
            .map(|((cand, coeffs), poles)| (cand, coeffs, poles))
            .filter(|(_, coeffs, _)| !coeffs.is_empty() && gate_val > STRENGTH_EPS);

        if let Some((cand, coeffs, poles)) = frame_data {
            fft_forward.process(&mut frame_buf);

            // Target poles: only F1/F2 move (smoothed track + strength); the rest stay put.
            let mut moved_pairs = poles.pairs.clone();
            for p in moved_pairs.iter_mut() {
                if (p.freq_hz - cand.f1.freq_hz).abs() < 1.0 {
                    p.freq_hz =
                        correction::moved_pole_freq(tp_f1(&tracks, af_f), target_f1, strength);
                } else if (p.freq_hz - cand.f2.freq_hz).abs() < 1.0 {
                    p.freq_hz =
                        correction::moved_pole_freq(tp_f2(&tracks, af_f), target_f2, strength);
                }
            }
            let coeffs_target = monic_to_analysis(&lpc::poles_to_coeffs(
                &moved_pairs,
                &poles.real_roots,
                analysis_rate,
            ));

            // H(k) = |A_orig / A_target| (clamped, with roll-off beyond the model Nyquist).
            let h_db = correction::h_ratio_db(
                coeffs,
                &coeffs_target,
                fft_size,
                sample_rate as f32,
                analysis_rate,
            );

            // Y = X · 10^(H·gate/20), conjugate-symmetric.
            for k in 0..half {
                let scale = 10.0_f32.powf(h_db[k] * gate_val / 20.0);
                frame_buf[k] *= scale;
            }
            for k in 1..half - 1 {
                frame_buf[fft_size - k] = frame_buf[k].conj();
            }

            fft_inverse.process(&mut frame_buf);

            // Synthesis window + per-frame RMS alignment (buffers are allocated outside the
            // loop to avoid two heap allocations per hop).
            for (i, (s, w)) in padded[start..start + fft_size]
                .iter()
                .zip(analysis_window.iter())
                .enumerate()
            {
                dry_windowed[i] = s * w;
            }
            for (i, c) in frame_buf.iter().enumerate() {
                wet_windowed[i] = c.re * inv_n;
            }
            correction::match_frame_energy(&dry_windowed, &mut wet_windowed);
            for i in 0..fft_size {
                ola[start + i] += wet_windowed[i] * synthesis_window[i];
                win_sum[start + i] += synthesis_window[i] * synthesis_window[i];
            }
        } else {
            // Unvoiced or gate off: plain OLA.
            for i in 0..fft_size {
                ola[start + i] += frame_buf[i].re * synthesis_window[i];
                win_sum[start + i] += synthesis_window[i] * synthesis_window[i];
            }
        }

        start += hop;
    }

    // ── 3. Normalize + truncate + protect ──────────────────────────────
    for (s, w) in ola.iter_mut().zip(win_sum.iter()) {
        if *w > 1.0e-8 {
            *s /= *w;
        }
    }
    let mut out = vec![0.0_f32; input.len()];
    out.copy_from_slice(&ola[pad_left..pad_left + input.len()]);
    correction::soft_limit(&mut out, input);
    Ok(out)
}

/// F1 on the smoothed track at `af_f` (falls back to 0; callers guard on empty candidates).
fn tp_f1(tracks: &[track::TrackPoint], af_f: f32) -> f32 {
    track::interpolate_at(tracks, af_f)
        .map(|t| t.f1_hz)
        .unwrap_or(0.0)
}

/// F2 on the smoothed track at `af_f`.
fn tp_f2(tracks: &[track::TrackPoint], af_f: f32) -> f32 {
    track::interpolate_at(tracks, af_f)
        .map(|t| t.f2_hz)
        .unwrap_or(0.0)
}

/// Monic polynomial in ascending powers of z → analysis coefficients a[1..=p].
///
/// A(z⁻¹) = z⁻ⁿ·P(z) ⇒ a_k = c_{n−k} (drop P's top coefficient, then reverse).
fn monic_to_analysis(monic: &[f32]) -> Vec<f32> {
    if monic.len() < 2 {
        return Vec::new();
    }
    monic[..monic.len() - 1].iter().rev().copied().collect()
}

/// Hann window.
fn hann_window(len: usize) -> Vec<f32> {
    if len <= 1 {
        return vec![1.0; len];
    }
    let denom = (len - 1) as f32;
    (0..len)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / denom).cos())
        .collect()
}

/// Multichannel PCM formant morph (public API).
///
/// - channels == 0: error.
/// - channels == 1: mono path.
/// - channels >= 2: run the mono algorithm on the channel average, then add the
///   `wet - dry` delta back to every channel (keeps inter-channel differences and imaging).
pub fn apply_formant_morph_interleaved(
    input: &[f32],
    sample_rate: u32,
    channels: usize,
    params: &ClipFormantMorph,
) -> Result<Vec<f32>, String> {
    if channels == 0 {
        return Err("channels == 0".to_string());
    }
    if channels == 1 {
        return apply_formant_morph_mono(input, sample_rate, params);
    }
    if input.is_empty() || !params.enabled {
        return Ok(input.to_vec());
    }
    let frames = input.len() / channels;
    if frames == 0 {
        return Ok(input.to_vec());
    }

    let mono = average_channels_to_mono(input, channels, frames);
    let processed_mono = apply_formant_morph_mono(&mono, sample_rate, params)?;

    Ok(apply_mono_delta_to_interleaved(
        input,
        channels,
        &mono,
        &processed_mono,
    ))
}

/// Vowel → target formant preset (F1, F2 in Hz).
///
/// Currently has no callers (the frontend sends explicit `target_f1_hz / target_f2_hz`); kept
/// as a lookup utility. The algorithm does not depend on it.
pub fn vowel_formant_preset(vowel: &str) -> Option<(f64, f64)> {
    match vowel.trim().to_ascii_lowercase().as_str() {
        "a" | "aa" | "ah" | "啊" | "あ" | "ア" => Some((800.0, 1_200.0)),
        "e" | "eh" | "诶" | "欸" | "え" | "エ" => Some((500.0, 1_900.0)),
        "i" | "ee" | "yi" | "衣" | "い" | "イ" => Some((300.0, 2_300.0)),
        "o" | "oh" | "哦" | "お" | "オ" => Some((500.0, 900.0)),
        "u" | "oo" | "wu" | "乌" | "う" | "ウ" => Some((350.0, 750.0)),
        _ => None,
    }
}

// ── Internal helpers ────────────────────────────────────────────────────

fn average_channels_to_mono(input: &[f32], channels: usize, frames: usize) -> Vec<f32> {
    let mut mono = vec![0.0_f32; frames];
    let inv_ch = 1.0 / channels as f32;
    for frame_idx in 0..frames {
        let mut sum = 0.0_f32;
        for ch in 0..channels {
            sum += input[frame_idx * channels + ch];
        }
        mono[frame_idx] = sum * inv_ch;
    }
    mono
}

fn apply_mono_delta_to_interleaved(
    input: &[f32],
    channels: usize,
    dry_mono: &[f32],
    wet_mono: &[f32],
) -> Vec<f32> {
    let frames = dry_mono.len().min(wet_mono.len());
    let mut out = input.to_vec();
    for frame_idx in 0..frames {
        let delta = wet_mono[frame_idx] - dry_mono[frame_idx];
        for ch in 0..channels {
            let idx = frame_idx * channels + ch;
            let v = input[idx] + delta;
            out[idx] = if !v.is_finite() {
                0.0
            } else {
                v.clamp(-0.99, 0.99)
            };
        }
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────
#[cfg(test)]
mod tests;
