//! Clip source formant statistics (for frontend visualization).
//!
//! Design notes: docs/backend/hifishifter-kernel/formant_morph/analysis.md

use super::decimator::Decimator;
use super::{lpc, track, ANALYSIS_FRAME_SEC, ANALYSIS_HOP_SEC, ANALYSIS_TARGET_RATE, LPC_ORDER};
use crate::error_code::ErrorCode;

/// Maximum points of the sparse track sampling (bounds the IPC payload size).
const TRACK_MAX_POINTS: usize = 64;

#[derive(Debug, Clone)]
pub struct FormantAnalysisSummary {
    /// Statistical source F1 (median over detected frames, Hz; 0 when nothing detected).
    pub source_f1_hz: f32,
    pub source_f2_hz: f32,
    /// Sparse track (t_norm in [0,1], f1_hz, f2_hz): detected frames only, ascending in time.
    pub track: Vec<(f32, f32, f32)>,
    /// Fraction of analysis frames with detected candidates, [0,1]. Too low means the material
    /// is unsuited to formant adjustment.
    pub voiced_ratio: f32,
    /// Diagnostic message: "source_too_short" / "no_voiced_frames".
    pub message: Option<&'static str>,
}

/// Analyzes the source formants of mono PCM:
/// 1. Validate rate/length (fewer than two analysis frames -> source_too_short).
/// 2. Downsample to the analysis domain -> per-frame LPC -> root finding -> candidate screening
///    (same source as the DSP).
/// 3. Median F1/F2 and voiced ratio; the track is downsampled to <= TRACK_MAX_POINTS.
pub fn analyze_clip_formants(mono: &[f32], sr: u32) -> FormantAnalysisSummary {
    let empty = |msg| FormantAnalysisSummary {
        source_f1_hz: 0.0,
        source_f2_hz: 0.0,
        track: Vec::new(),
        voiced_ratio: 0.0,
        message: Some(msg),
    };

    let Some(mut decimator) = Decimator::new(sr, ANALYSIS_TARGET_RATE as u32) else {
        return empty(ErrorCode::SourceTooShort.code());
    };
    let analysis_rate = decimator.analysis_rate();
    let analysis = decimator.process(mono);
    let frame_len = (analysis_rate * ANALYSIS_FRAME_SEC).round() as usize;
    let hop = (analysis_rate * ANALYSIS_HOP_SEC).round() as usize;
    if analysis.len() < frame_len * 2 {
        return empty(ErrorCode::SourceTooShort.code());
    }

    // Per-frame analysis (identical in source to the DSP main flow)
    let mut detected: Vec<(f32, f32, f32)> = Vec::new(); // (t_sec, f1, f2)
    let mut total_frames = 0usize;
    let mut start = 0usize;
    while start + frame_len <= analysis.len() {
        total_frames += 1;
        if let Some(lpc_res) = lpc::analyze_frame(
            &analysis[start..start + frame_len],
            analysis_rate,
            LPC_ORDER,
        ) {
            if let Some(roots) = lpc::poly_roots(&lpc::coeffs_to_monic(&lpc_res.coeffs)) {
                let poles = lpc::roots_to_poles(&roots, analysis_rate);
                if let Some(cand) = track::select_f1_f2(
                    &poles,
                    &lpc_res.coeffs,
                    analysis_rate,
                    lpc_res.residual_ratio,
                ) {
                    let t = (start + frame_len / 2) as f32 / analysis_rate;
                    detected.push((t, cand.f1.freq_hz, cand.f2.freq_hz));
                }
            }
        }
        start += hop;
    }

    if detected.is_empty() || total_frames == 0 {
        return empty(ErrorCode::NoVoicedFrames.code());
    }

    // Median statistics (F1/F2 medians taken independently)
    let median = |mut vals: Vec<f32>| -> f32 {
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        vals[vals.len() / 2]
    };
    let f1s: Vec<f32> = detected.iter().map(|d| d.1).collect();
    let f2s: Vec<f32> = detected.iter().map(|d| d.2).collect();

    // Downsample the track to <= TRACK_MAX_POINTS, t normalized to [0,1]
    let total_sec = analysis.len() as f32 / analysis_rate;
    let stride = detected.len().div_ceil(TRACK_MAX_POINTS);
    let track: Vec<(f32, f32, f32)> = detected
        .iter()
        .step_by(stride)
        .map(|(t, f1, f2)| (t / total_sec, *f1, *f2))
        .collect();

    FormantAnalysisSummary {
        source_f1_hz: median(f1s),
        source_f2_hz: median(f2s),
        track,
        voiced_ratio: detected.len() as f32 / total_frames as f32,
        message: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// Synthesizes a steady-state vowel (parallel resonators + pulse train), as in the DSP tests.
    fn synth_vowel(f0: f32, f1: f32, f2: f32, sr: u32, secs: f32) -> Vec<f32> {
        let sr = sr as f32;
        let n = (sr * secs) as usize;
        let period = (sr / f0).round() as usize;
        let r1 = (-(std::f32::consts::PI * 80.0) / sr).exp();
        let t1 = 2.0 * std::f32::consts::PI * f1 / sr;
        let r2 = (-(std::f32::consts::PI * 100.0) / sr).exp();
        let t2 = 2.0 * std::f32::consts::PI * f2 / sr;
        let mut y1 = [0.0_f32; 2];
        let mut y2 = [0.0_f32; 2];
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let x = if i % period == 0 { 1.0 } else { 0.0 };
            let o1 = x + 2.0 * r1 * t1.cos() * y1[0] - r1 * r1 * y1[1];
            y1[1] = y1[0];
            y1[0] = o1;
            let o2 = x + 2.0 * r2 * t2.cos() * y2[0] - r2 * r2 * y2[1];
            y2[1] = y2[0];
            y2[0] = o2;
            out.push((o1 + o2) * 0.15);
        }
        out
    }

    #[test]
    fn analyzes_synthetic_vowel_formants() {
        let signal = synth_vowel(150.0, 800.0, 1_200.0, SR, 0.5);
        let summary = analyze_clip_formants(&signal, SR);
        assert_eq!(summary.message, None);
        assert!(
            (summary.source_f1_hz - 800.0).abs() / 800.0 < 0.10,
            "F1 统计 {} 偏离真值过大",
            summary.source_f1_hz
        );
        assert!(
            (summary.source_f2_hz - 1_200.0).abs() / 1_200.0 < 0.10,
            "F2 统计 {} 偏离真值过大",
            summary.source_f2_hz
        );
        assert!(
            summary.voiced_ratio > 0.8,
            "voiced_ratio={}",
            summary.voiced_ratio
        );
        assert!(!summary.track.is_empty());
        assert!(summary.track.len() <= TRACK_MAX_POINTS);
        // t is normalized and strictly increasing
        for w in summary.track.windows(2) {
            assert!(w[1].0 > w[0].0);
        }
    }

    #[test]
    fn silence_reports_no_voiced_frames() {
        let signal = vec![0.0_f32; SR as usize]; // 1 s of silence
        let summary = analyze_clip_formants(&signal, SR);
        assert_eq!(summary.message, Some("no_voiced_frames"));
        assert!((summary.voiced_ratio - 0.0).abs() < 1e-6);
        assert!(summary.track.is_empty());
    }

    #[test]
    fn too_short_input_reports_source_too_short() {
        let summary = analyze_clip_formants(&[0.1_f32; 100], SR);
        assert_eq!(summary.message, Some("source_too_short"));
    }
}
