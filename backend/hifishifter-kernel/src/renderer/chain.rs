//! ProcessorChain: a composable chain of stages ([`ProcessingStage`] -> [`ClipProcessor`]).
//!
//! Built-in stages: [`WorldVocoderStage`], [`HiFiGanStage`]; presets: [`world_chain()`],
//! [`hifigan_chain()`].
//!
//! Design notes: docs/backend/hifishifter-kernel/renderer/chain.md

use super::traits::{
    ClipProcessContext, ClipProcessor, ParamDescriptor, ProcessorCapabilities, RenderContext,
    Renderer,
};

static HIFIGAN_BREATH_OPTIONS: [(&str, i32); 2] = [("Off", 0), ("On", 1)];

pub const HIFIGAN_SEPARATION_PARAM_ID: &str = "breath_enabled";

/// Threshold for "tension curve is active"; shared with
/// `state::TimelineState::migrate_legacy_breath_separation`.
pub const TENSION_ACTIVE_EPSILON: f32 = 1.0e-3;

/// NSF-HiFiGAN-only parameters (shared mix parameters: `renderer::common_params`).
static HIFIGAN_PARAM_DESCRIPTORS: [ParamDescriptor; 5] = [
    ParamDescriptor {
        id: "breath_enabled",
        // Means "do harmonic/noise separation", not "breath switch" (tension depends on it too).
        display_name: "Harmonic Separation",
        group: "NSF-HiFiGAN",
        kind: super::traits::ParamKind::StaticEnum {
            options: &HIFIGAN_BREATH_OPTIONS,
            default_value: 0,
        },
    },
    ParamDescriptor {
        id: "breath_gain",
        display_name: "Breath Gain",
        group: "NSF-HiFiGAN",
        kind: super::traits::ParamKind::AutomationCurve {
            unit: "x",
            default_value: 1.0,
            min_value: 0.0,
            max_value: 2.0,
        },
    },
    ParamDescriptor {
        id: "hifigan_tension",
        display_name: "Tension",
        group: "NSF-HiFiGAN",
        kind: super::traits::ParamKind::AutomationCurve {
            unit: "%",
            default_value: 0.0,
            min_value: -100.0,
            max_value: 100.0,
        },
    },
    ParamDescriptor {
        id: "hifigan_growl",
        display_name: "Growl",
        group: "NSF-HiFiGAN",
        kind: super::traits::ParamKind::AutomationCurve {
            unit: "%",
            default_value: 0.0,
            min_value: 0.0,
            max_value: 100.0,
        },
    },
    ParamDescriptor {
        id: "formant_shift_cents",
        display_name: "Formant Shift",
        group: "NSF-HiFiGAN",
        kind: super::traits::ParamKind::AutomationCurve {
            // +-1200 cents. Positive = formant shifts up (thinner voice), the opposite of
            // OpenUtau: `gender = -formant_shift_cents / 12`.
            unit: "cents",
            default_value: 0.0,
            min_value: -1200.0,
            max_value: 1200.0,
        },
    },
];

pub struct StageContext<'a> {
    pub clip_ctx: &'a ClipProcessContext<'a>,
}

pub trait ProcessingStage: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;
    fn param_descriptors(&self) -> &'static [ParamDescriptor] {
        &[]
    }
    fn process(&self, input_pcm: Vec<f32>, ctx: &StageContext<'_>) -> Result<Vec<f32>, String>;
}

pub struct ProcessorChain {
    pub id: String,
    pub display_name: String,
    pub stages: Vec<Box<dyn ProcessingStage>>,
    /// When `true` the caller skips the external pre-stretch and passes `playback_rate` through
    /// [`ClipProcessContext`].
    pub handles_time_stretch: bool,
}

impl ClipProcessor for ProcessorChain {
    fn id(&self) -> &str {
        &self.id
    }

    fn display_name(&self) -> &str {
        &self.display_name
    }

    fn is_available(&self) -> bool {
        true
    }

    fn capabilities(&self) -> ProcessorCapabilities {
        ProcessorCapabilities {
            handles_time_stretch: self.handles_time_stretch,
            supports_formant: false,
            supports_breathiness: self.stages.iter().any(|stage| stage.id() == "nsf_hifigan"),
        }
    }

    fn param_descriptors(&self) -> Vec<ParamDescriptor> {
        self.stages
            .iter()
            .flat_map(|s| s.param_descriptors().iter().cloned())
            .collect()
    }

    fn process(&self, ctx: &ClipProcessContext<'_>) -> Result<Vec<f32>, String> {
        let stage_ctx = StageContext { clip_ctx: ctx };
        let mut pcm = ctx.mono_pcm.to_vec();
        for stage in &self.stages {
            pcm = stage.process(pcm, &stage_ctx)?;
        }
        Ok(pcm)
    }
}

pub struct WorldVocoderStage;

impl ProcessingStage for WorldVocoderStage {
    fn id(&self) -> &str {
        "world_vocoder"
    }

    fn display_name(&self) -> &str {
        "WORLD 声码器"
    }

    fn param_descriptors(&self) -> &'static [ParamDescriptor] {
        &[]
    }

    fn process(&self, input_pcm: Vec<f32>, ctx: &StageContext<'_>) -> Result<Vec<f32>, String> {
        let cc = ctx.clip_ctx;
        if !crate::world_vocoder::is_available() {
            return Ok(input_pcm);
        }
        let render_ctx = RenderContext {
            mono_pcm: &input_pcm,
            channel_index: cc.channel_index,
            sample_rate: cc.sample_rate,
            seg_start_sec: cc.seg_start_sec,
            seg_end_sec: cc.seg_end_sec,
            clip_start_sec: cc.clip_start_sec,
            frame_period_ms: cc.frame_period_ms,
            pitch_edit: cc.pitch_edit,
            clip_midi: cc.clip_midi,
            clip_id: cc.clip_id,
            extra_params: cc.extra_params,
        };
        crate::renderer::world::WorldRenderer.render(&render_ctx)
    }
}

pub struct HiFiGanStage;

/// Resolves the constant mix gain of the noise branch. A missing curve returns 1.0 (noise added
/// unchanged), not 0: see the design notes page.
fn resolve_noise_gain(breath_curve: Option<&[f32]>) -> f32 {
    breath_curve.and_then(|c| c.first().copied()).unwrap_or(1.0)
}

/// Samples an automation curve at an absolute time; out of range = hold-last, as
/// `audio_engine/mix.rs::sample_automation_curve` (design notes page).
// `pub`: the app-side cross-check test compares it with the preview sampler.
pub fn sample_curve_at_abs_sec(
    curve: Option<&[f32]>,
    abs_sec: f64,
    frame_period_ms: f64,
    default_value: f32,
) -> f32 {
    super::utils::sample_curve_linear_beyond(
        curve.unwrap_or(&[]),
        abs_sec,
        frame_period_ms,
        super::utils::BeyondEnd::HoldLast,
    )
    .unwrap_or(default_value)
}

/// Aligns the noise (breath) stem to the timeline length of the harmonic output, using the
/// external stretch algorithm (not linear resampling); see the design notes page.
pub fn align_noise_stem_to_len(
    noise: &[f32],
    sample_rate: u32,
    target_len: usize,
    algorithm: crate::time_stretch::StretchAlgorithm,
) -> Vec<f32> {
    if target_len == 0 || noise.is_empty() {
        return Vec::new();
    }
    if noise.len() == target_len {
        return noise.to_vec();
    }
    if noise.len() == 1 {
        return vec![noise[0]; target_len];
    }
    crate::time_stretch::time_stretch_interleaved(noise, 1, sample_rate, target_len, algorithm)
}

impl ProcessingStage for HiFiGanStage {
    fn id(&self) -> &str {
        "nsf_hifigan"
    }

    fn display_name(&self) -> &str {
        "NSF-HiFiGAN"
    }

    fn param_descriptors(&self) -> &'static [ParamDescriptor] {
        &HIFIGAN_PARAM_DESCRIPTORS
    }

    fn process(&self, input_pcm: Vec<f32>, ctx: &StageContext<'_>) -> Result<Vec<f32>, String> {
        let cc = ctx.clip_ctx;
        if !crate::nsf_hifigan_onnx::is_available() {
            return Ok(input_pcm);
        }

        let formant_curve = cc
            .extra_curves
            .get("formant_shift_cents")
            .map(|v| v.as_slice());
        let tension_curve = cc.extra_curves.get("hifigan_tension").map(|v| v.as_slice());
        let growl_curve = cc.extra_curves.get("hifigan_growl").map(|v| v.as_slice());

        // Tension takes part when the curve deviates from 0 (same as the render key). Do not
        // re-check the switch: `cc.extra_curves` is gated upstream (design notes page).
        let tension_active = tension_curve.is_some_and(|c| {
            c.iter()
                .any(|v| v.is_finite() && v.abs() > TENSION_ACTIVE_EPSILON)
        });
        let growl_active = growl_curve.is_some_and(|c| {
            c.iter()
                .any(|v| v.is_finite() && v.abs() > TENSION_ACTIVE_EPSILON)
        });

        // Separation gate: tension also requires separation; switch off must not run HNSEP
        // (design notes page). Keep the `tension_active ||` term.
        let separation_switch_on =
            crate::pitch_editing::extra_param_enabled(cc.extra_params, HIFIGAN_SEPARATION_PARAM_ID);

        let needs_separation = tension_active || growl_active || separation_switch_on;

        if needs_separation && !crate::hnsep_onnx::is_available() {
            // Never degrade silently (the non-separation path ignores tension): fail the clip
            // render so nothing is cached; `render_background_pass` logs and keeps waiting.
            let what = if tension_active && growl_active && separation_switch_on {
                "气声分离、张力与怒音"
            } else if tension_active && growl_active {
                "张力与怒音"
            } else if growl_active && separation_switch_on {
                "气声分离与怒音"
            } else if growl_active {
                "怒音"
            } else if tension_active && separation_switch_on {
                "气声分离与张力"
            } else if tension_active {
                "张力"
            } else {
                "气声分离"
            };
            return Err(format!(
                "{what}需要谐波/噪声分离，但 HNSEP 模型不可用；\
                 请检查 models/hnsep 是否存在，或改用其他音高算法 (clip_id={})",
                cc.clip_id
            ));
        }

        if needs_separation {
            return self.process_breath(input_pcm, cc, formant_curve, tension_curve, growl_curve);
        }

        let render_ctx = RenderContext {
            mono_pcm: &input_pcm,
            channel_index: cc.channel_index,
            sample_rate: cc.sample_rate,
            seg_start_sec: cc.seg_start_sec,
            seg_end_sec: cc.seg_end_sec,
            clip_start_sec: cc.clip_start_sec,
            frame_period_ms: cc.frame_period_ms,
            pitch_edit: cc.pitch_edit,
            clip_midi: cc.clip_midi,
            clip_id: cc.clip_id,
            extra_params: cc.extra_params,
        };
        let renderer = crate::renderer::hifigan::HiFiGanRenderer;
        if (cc.playback_rate - 1.0).abs() > 1.0e-6 {
            if !crate::renderer::pitch_curve_is_renderable(cc.clip_midi) {
                // Unusable source F0: mel stretch needs excitation, so stretch externally in place
                // (the caller skipped the pre-stretch; raw PCM would truncate or zero-pad).
                return Ok(crate::time_stretch::time_stretch_interleaved(
                    &input_pcm,
                    1,
                    cc.sample_rate,
                    cc.out_frames,
                    crate::time_stretch::resolved_external_stretch_algorithm(),
                ));
            }
            return renderer.render_mel_stretch_with_formant(
                &render_ctx,
                cc.playback_rate,
                formant_curve,
            );
        }
        // Non-separation path: tension is stripped or absent, pass None.
        renderer.render_with_formant(&render_ctx, formant_curve, None)
    }
}

impl HiFiGanStage {
    /// Separation path: HNSEP split, Rd tension on the harmonic branch (waveform domain, before
    /// mel analysis), HiFiGAN on the harmonic, noise aligned and mixed by `breath_gain` (always
    /// mixed back, unit gain when the curve is missing). Design notes page.
    fn process_breath(
        &self,
        input_pcm: Vec<f32>,
        cc: &crate::renderer::traits::ClipProcessContext<'_>,
        formant_curve: Option<&[f32]>,
        tension_curve: Option<&[f32]>,
        growl_curve: Option<&[f32]>,
    ) -> Result<Vec<f32>, String> {
        let (harmonic, noise) = crate::hnsep_onnx::infer_harmonic_noise_mono(
            cc.clip_id,
            &input_pcm,
            cc.sample_rate,
            cc.channel_index,
            cc.source_fingerprint,
        )?;

        let tensioned_harmonic = Self::apply_rd_tension(&harmonic, cc, tension_curve);
        let tensioned_harmonic = Self::apply_growl(&tensioned_harmonic, cc, growl_curve);

        // Harmonic branch: usable F0 -> HiFiGAN, else external stretch (an all-zero curve also
        // falls back, not just an empty one); both output `out_frames`.
        let processed_harmonic = if !crate::renderer::pitch_curve_is_renderable(cc.clip_midi) {
            if (cc.playback_rate - 1.0).abs() > 1.0e-6 {
                crate::time_stretch::time_stretch_interleaved(
                    &tensioned_harmonic,
                    1,
                    cc.sample_rate,
                    cc.out_frames,
                    crate::time_stretch::resolved_external_stretch_algorithm(),
                )
            } else {
                tensioned_harmonic
            }
        } else {
            let render_ctx = RenderContext {
                mono_pcm: &tensioned_harmonic,
                channel_index: cc.channel_index,
                sample_rate: cc.sample_rate,
                seg_start_sec: cc.seg_start_sec,
                seg_end_sec: cc.seg_end_sec,
                clip_start_sec: cc.clip_start_sec,
                frame_period_ms: cc.frame_period_ms,
                pitch_edit: cc.pitch_edit,
                clip_midi: cc.clip_midi,
                clip_id: cc.clip_id,
                extra_params: cc.extra_params,
            };
            let renderer = crate::renderer::hifigan::HiFiGanRenderer;
            if (cc.playback_rate - 1.0).abs() > 1.0e-6 {
                renderer.render_mel_stretch_with_formant(
                    &render_ctx,
                    cc.playback_rate,
                    formant_curve,
                )?
            } else {
                renderer.render_with_formant_with_growl(
                    &render_ctx,
                    formant_curve,
                    tension_curve,
                    growl_curve,
                )?
            }
        };

        // Noise is mixed back at unit gain even with breath off (design notes page).
        let breath_curve = cc.extra_curves.get("breath_gain").map(|v| v.as_slice());

        // Fast path only for a present and all-zero curve; a missing curve must mix (default 1.0).
        let gain_is_zero =
            breath_curve.is_some_and(|c| c.is_empty() || c.iter().all(|&v| v.abs() < f32::EPSILON));
        if gain_is_zero {
            return Ok(processed_harmonic);
        }

        // Align noise to the harmonic length with the stretch algorithm (no `min()`, no linear
        // resampling).
        let noise_aligned = align_noise_stem_to_len(
            &noise,
            cc.sample_rate,
            processed_harmonic.len(),
            crate::time_stretch::resolved_external_stretch_algorithm(),
        );
        let out_len = processed_harmonic.len();
        // Guard: an empty noise stem would make zip yield empty; "no noise" must degrade to
        // "harmonic only".
        if noise_aligned.is_empty() {
            return Ok(processed_harmonic);
        }

        let has_varying_curve = breath_curve.is_some_and(|c| {
            if c.len() <= 1 {
                return false;
            }
            let first = c[0];
            c.iter().any(|&v| (v - first).abs() > f32::EPSILON)
        });

        let mixed: Vec<f32> = if has_varying_curve {
            let inv_sample_rate = 1.0 / cc.sample_rate.max(1) as f64;
            processed_harmonic
                .iter()
                .zip(noise_aligned.iter())
                .take(out_len)
                .enumerate()
                .map(|(index, (&h, &n))| {
                    let abs_sec = cc.seg_start_sec + index as f64 * inv_sample_rate;
                    let gain =
                        sample_curve_at_abs_sec(breath_curve, abs_sec, cc.frame_period_ms, 1.0);
                    h + n * gain
                })
                .collect()
        } else {
            // Constant gain (typically 1.0): use uniform multiplier, auto-vectorizable
            let gain = resolve_noise_gain(breath_curve);
            if (gain - 1.0).abs() < f32::EPSILON {
                // gain == 1.0: simple addition, most common case for unity_breath
                processed_harmonic
                    .iter()
                    .zip(noise_aligned.iter())
                    .take(out_len)
                    .map(|(&h, &n)| h + n)
                    .collect()
            } else {
                processed_harmonic
                    .iter()
                    .zip(noise_aligned.iter())
                    .take(out_len)
                    .map(|(&h, &n)| h + n * gain)
                    .collect()
            }
        };

        Ok(mixed)
    }

    /// Applies Rd tension to the harmonic branch: samples source f0 (`cc.clip_midi`) and target f0
    /// (`cc.pitch_edit`, else source) on the [`crate::rd_tension::HOP`] grid and calls
    /// [`crate::rd_tension::RdTension::apply`]. Returns the input unchanged without tension or
    /// source f0. `tension_curve` is -100..100. Time bases: design notes page.
    fn apply_rd_tension(
        harmonic: &[f32],
        cc: &crate::renderer::traits::ClipProcessContext<'_>,
        tension_curve: Option<&[f32]>,
    ) -> Vec<f32> {
        let Some(curve) = tension_curve else {
            return harmonic.to_vec();
        };
        if curve.is_empty() || harmonic.is_empty() {
            return harmonic.to_vec();
        }
        if !curve
            .iter()
            .any(|v| v.is_finite() && v.abs() > TENSION_ACTIVE_EPSILON)
        {
            return harmonic.to_vec();
        }
        if cc.clip_midi.is_empty() {
            return harmonic.to_vec();
        }

        let sr = cc.sample_rate;
        if sr == 0 {
            return harmonic.to_vec();
        }
        let rate = if cc.playback_rate.is_finite() && cc.playback_rate > 1e-6 {
            cc.playback_rate
        } else {
            1.0
        };
        let frames = harmonic.len().div_ceil(crate::rd_tension::HOP) + 1;

        let mut source_f0 = Vec::with_capacity(frames);
        let mut target_f0 = Vec::with_capacity(frames);
        for m in 0..frames {
            let abs_sec =
                cc.seg_start_sec + (m * crate::rd_tension::HOP) as f64 / (sr as f64) / rate;
            let src = crate::renderer::utils::clip_midi_at_time(
                cc.frame_period_ms,
                cc.clip_start_sec,
                cc.clip_midi,
                abs_sec,
            );
            source_f0.push(if src > 0.0 {
                440.0 * 2.0f64.powf((src - 69.0) / 12.0)
            } else {
                0.0
            });
            // Target pitch: user edit, else source (as hifigan's `midi_fn`).
            let target = crate::renderer::utils::edit_midi_at_time_or_none(
                cc.frame_period_ms,
                cc.pitch_edit,
                abs_sec,
            )
            .unwrap_or(src);
            target_f0.push(if target > 0.0 {
                440.0 * 2.0f64.powf((target - 69.0) / 12.0)
            } else {
                0.0
            });
        }

        let fp = cc.frame_period_ms.max(0.1);
        let tension_at = |sample_idx: usize| -> f64 {
            let abs_sec = cc.seg_start_sec + (sample_idx as f64) / (sr as f64) / rate;
            sample_curve_at_abs_sec(Some(curve), abs_sec, fp, 0.0) as f64
        };
        let target_at = |sample_idx: usize| -> f64 {
            let m = sample_idx / crate::rd_tension::HOP;
            target_f0.get(m).copied().unwrap_or(0.0)
        };

        crate::rd_tension::RdTension::apply(harmonic, &source_f0, sr, tension_at, target_at)
    }

    /// Applies GRWC growl to the harmonic branch (waveform domain); the curve is sampled by
    /// absolute seconds. Missing / all-zero curve returns the input; non-finite values count as 0.
    fn apply_growl(
        harmonic: &[f32],
        cc: &crate::renderer::traits::ClipProcessContext<'_>,
        growl_curve: Option<&[f32]>,
    ) -> Vec<f32> {
        let Some(curve) = growl_curve else {
            return harmonic.to_vec();
        };
        if harmonic.is_empty()
            || cc.sample_rate == 0
            || !curve
                .iter()
                .any(|v| v.is_finite() && v.abs() > TENSION_ACTIVE_EPSILON)
        {
            return harmonic.to_vec();
        }
        let fp = cc.frame_period_ms.max(0.1);
        let inv_sr = 1.0 / cc.sample_rate.max(1) as f64;
        let rate = if cc.playback_rate.is_finite() && cc.playback_rate > 1e-6 {
            cc.playback_rate
        } else {
            1.0
        };

        // One pass over the whole signal, not per block: per-block calls reset the filter state
        // and turn 50 ms seams into mechanical tremolo.
        crate::growl::apply_growl_envelope(harmonic, cc.sample_rate, |i| {
            let abs_sec = cc.seg_start_sec + i as f64 * inv_sr / rate;
            let v = sample_curve_at_abs_sec(Some(curve), abs_sec, fp, 0.0);
            f64::from(v.clamp(0.0, 100.0)) / 100.0
        })
    }
}

/// Builds the WORLD vocoder chain.
pub fn world_chain() -> ProcessorChain {
    ProcessorChain {
        id: "world".into(),
        display_name: "WORLD Vocoder".into(),
        stages: vec![Box::new(WorldVocoderStage)],
        handles_time_stretch: false,
    }
}

/// Builds the NSF-HiFiGAN chain.
pub fn hifigan_chain() -> ProcessorChain {
    ProcessorChain {
        id: "nsf_hifigan".into(),
        display_name: "NSF-HiFiGAN".into(),
        stages: vec![Box::new(HiFiGanStage)],
        handles_time_stretch: false,
    }
}

#[cfg(test)]
mod tests;
