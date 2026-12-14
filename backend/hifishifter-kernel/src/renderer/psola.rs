//! TD-PSOLA renderer: time-domain pitch shifting with no vocoder and no model.
//!
//! The source pitch is the project's pitch line (`clip_midi`), the target is
//! the edited pitch (`pitch_edit`), exactly as for the WORLD renderer. The
//! DSP lives in [`crate::td_psola`]. Output length always equals input length.

use super::traits::{RenderContext, Renderer, RendererCapabilities};
use super::utils::{clip_midi_at_time, edit_midi_at_time_or_none};
use crate::state::SynthPipelineKind;

/// Control points for the f0 / ratio curves are taken every this many samples
/// and linearly interpolated in between (5 ms frames are ~220 samples at
/// 44.1 kHz, so this is well below the curve resolution).
const CONTROL_STEP: usize = 32;

/// Ratios closer to 1 than this count as "no shift".
const UNITY_EPS: f32 = 1.0e-4;

pub struct TdPsolaRenderer;

/// Per-sample source f0 (Hz, 0 = unvoiced) and pitch ratio for one segment.
pub(crate) struct PsolaCurves {
    pub f0_hz: Vec<f32>,
    pub ratio: Vec<f32>,
}

impl PsolaCurves {
    /// Whether anything in the segment is actually shifted.
    pub fn any_shift(&self) -> bool {
        self.f0_hz
            .iter()
            .zip(&self.ratio)
            .any(|(&f, &r)| f > 0.0 && (r - 1.0).abs() > UNITY_EPS)
    }
}

/// `(source f0 in Hz, ratio)` at one absolute time. Unvoiced: `(0, 1)`.
fn control_point(ctx: &RenderContext<'_>, abs_time_sec: f64, max_ratio: f64) -> (f32, f32) {
    let fp = ctx.frame_period_ms;
    let orig = clip_midi_at_time(fp, ctx.clip_start_sec, ctx.clip_midi, abs_time_sec);
    if !(orig.is_finite() && orig > 0.0) {
        return (0.0, 1.0);
    }
    let target = match edit_midi_at_time_or_none(fp, ctx.pitch_edit, abs_time_sec) {
        Some(v) if v.is_finite() && v > 0.0 => v,
        _ => orig,
    };
    let f0 = 440.0 * 2f64.powf((orig - 69.0) / 12.0);
    let ratio = 2f64
        .powf((target - orig) / 12.0)
        .clamp(1.0 / max_ratio, max_ratio);
    (f0 as f32, ratio as f32)
}

/// Samples the pitch curves for the segment in `ctx`.
pub(crate) fn build_curves(ctx: &RenderContext<'_>, max_ratio: f64) -> PsolaCurves {
    let len = ctx.mono_pcm.len();
    let sr = f64::from(ctx.sample_rate.max(1));
    let mut f0_hz = vec![0.0f32; len];
    let mut ratio = vec![1.0f32; len];
    if len == 0 {
        return PsolaCurves { f0_hz, ratio };
    }
    let at = |i: usize| control_point(ctx, ctx.seg_start_sec + i as f64 / sr, max_ratio);

    let mut i0 = 0usize;
    let mut p0 = at(0);
    while i0 < len {
        let i1 = (i0 + CONTROL_STEP).min(len - 1);
        let p1 = if i1 == i0 { p0 } else { at(i1) };
        let span = (i1 - i0).max(1) as f32;
        let end = if i1 == len - 1 { len } else { i1 };
        for (i, (f, r)) in f0_hz[i0..end]
            .iter_mut()
            .zip(&mut ratio[i0..end])
            .enumerate()
        {
            let t = i as f32 / span;
            if p0.0 > 0.0 && p1.0 > 0.0 {
                // Interpolate in the log domain so glides stay even in cents.
                *f = p0.0 * (p1.0 / p0.0).powf(t);
                *r = p0.1 * (p1.1 / p0.1).powf(t);
            } else {
                // Voicing boundary: hold the nearer control point.
                let p = if t < 0.5 { p0 } else { p1 };
                *f = p.0;
                *r = p.1;
            }
        }
        if end == len {
            break;
        }
        i0 = i1;
        p0 = p1;
    }
    PsolaCurves { f0_hz, ratio }
}

impl Renderer for TdPsolaRenderer {
    fn id(&self) -> &str {
        "td_psola"
    }

    fn display_name(&self) -> &str {
        "TD-PSOLA"
    }

    fn kind(&self) -> SynthPipelineKind {
        SynthPipelineKind::TdPsola
    }

    fn is_available(&self) -> bool {
        true
    }

    fn render(&self, ctx: &RenderContext<'_>) -> Result<Vec<f32>, String> {
        let params = crate::td_psola::PsolaParams::default();
        let curves = build_curves(ctx, params.max_ratio);
        // Nothing shifted: hand the input back bit for bit, so switching a
        // track to TD-PSOLA without editing it never colours the sound.
        if !curves.any_shift() {
            return Ok(ctx.mono_pcm.to_vec());
        }
        Ok(crate::td_psola::shift(
            ctx.mono_pcm,
            ctx.sample_rate,
            &curves.f0_hz,
            &curves.ratio,
            &params,
        ))
    }

    fn capabilities(&self) -> RendererCapabilities {
        RendererCapabilities {
            supports_realtime: true,
            prefers_prerender: false,
            max_pitch_shift_semitones: 24.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const SR: u32 = 44_100;
    const FP_MS: f64 = 5.0;

    fn tone(len: usize, hz: f64) -> Vec<f32> {
        // Pulse train through a one-pole low-pass: voice-ish, clear epochs.
        let mut y = vec![0.0f32; len];
        let mut phase = 0.0;
        let mut lp = 0.0f32;
        for v in y.iter_mut() {
            phase += hz / f64::from(SR);
            let pulse = if phase >= 1.0 {
                phase -= 1.0;
                1.0
            } else {
                0.0
            };
            lp = 0.9 * lp + 0.1 * pulse;
            *v = lp;
        }
        y
    }

    fn render(pcm: &[f32], clip_midi: &[f32], pitch_edit: &[f32], seg_start: f64) -> Vec<f32> {
        let params = HashMap::new();
        let ctx = RenderContext {
            mono_pcm: pcm,
            channel_index: 0,
            sample_rate: SR,
            seg_start_sec: seg_start,
            seg_end_sec: seg_start + pcm.len() as f64 / f64::from(SR),
            clip_start_sec: 0.0,
            frame_period_ms: FP_MS,
            pitch_edit,
            clip_midi,
            clip_id: "clip",
            extra_params: &params,
        };
        TdPsolaRenderer.render(&ctx).unwrap()
    }

    #[test]
    fn unedited_segment_is_returned_unchanged() {
        let pcm = tone(22_050, 220.0);
        let frames = 120;
        // A3 = 220 Hz. No edit at all, and an edit equal to the original.
        let midi = vec![57.0f32; frames];
        assert_eq!(render(&pcm, &midi, &[], 0.0), pcm);
        assert_eq!(render(&pcm, &midi, &midi, 0.0), pcm);
        // Unvoiced line: nothing to shift either.
        assert_eq!(
            render(&pcm, &vec![0.0; frames], &vec![64.0; frames], 0.0),
            pcm
        );
    }

    #[test]
    fn edited_segment_keeps_its_length() {
        let pcm = tone(30_001, 220.0);
        let frames = 160;
        let midi = vec![57.0f32; frames];
        let edit = vec![60.0f32; frames];
        let out = render(&pcm, &midi, &edit, 0.0);
        assert_eq!(out.len(), pcm.len());
        assert_ne!(out, pcm);
    }

    #[test]
    fn processor_chain_shifts_and_keeps_length() {
        use crate::renderer::{get_processor, ClipProcessContext};
        let pcm = tone(44_100, 220.0);
        let frames = 220;
        let midi = vec![57.0f32; frames];
        let edit = vec![64.0f32; frames];
        let curves = HashMap::new();
        let params = HashMap::new();
        let ctx = ClipProcessContext {
            mono_pcm: &pcm,
            channel_index: 0,
            sample_rate: SR,
            source_fingerprint: None,
            clip_start_sec: 0.0,
            seg_start_sec: 0.0,
            seg_end_sec: 1.0,
            frame_period_ms: FP_MS,
            pitch_edit: &edit,
            clip_midi: &midi,
            playback_rate: 1.0,
            out_frames: pcm.len(),
            clip_id: "clip",
            extra_curves: &curves,
            extra_params: &params,
        };
        let processor = get_processor(SynthPipelineKind::TdPsola);
        assert_eq!(processor.id(), "td_psola");
        assert!(!processor.capabilities().handles_time_stretch);
        let out = processor.process(&ctx).unwrap();
        assert_eq!(out.len(), pcm.len());
        assert_ne!(out, pcm);
        assert!(out.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn curves_follow_the_pitch_lines_and_the_segment_offset() {
        let pcm = vec![0.0f32; 4_410]; // 0.1 s segment starting at 1.0 s
        let frames = 400; // 2 s of curve
        let midi: Vec<f32> = (0..frames)
            .map(|i| if i < 210 { 0.0 } else { 69.0 })
            .collect();
        let edit = vec![81.0f32; frames];
        let params = HashMap::new();
        let ctx = RenderContext {
            mono_pcm: &pcm,
            channel_index: 0,
            sample_rate: SR,
            seg_start_sec: 1.0,
            seg_end_sec: 1.1,
            clip_start_sec: 0.0,
            frame_period_ms: FP_MS,
            pitch_edit: &edit,
            clip_midi: &midi,
            clip_id: "clip",
            extra_params: &params,
        };
        let curves = build_curves(&ctx, 4.0);
        assert_eq!(curves.f0_hz.len(), pcm.len());
        assert_eq!(curves.ratio.len(), pcm.len());
        // 1.00 s - 1.045 s is unvoiced (frames < 210), the rest is A4.
        assert_eq!(curves.f0_hz[100], 0.0);
        assert_eq!(curves.ratio[100], 1.0);
        let late = 4_000;
        assert!((curves.f0_hz[late] - 440.0).abs() < 0.01);
        assert!((curves.ratio[late] - 2.0).abs() < 1e-4);
    }
}
