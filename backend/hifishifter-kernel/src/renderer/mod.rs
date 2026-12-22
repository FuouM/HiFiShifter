//! Renderer module: the unified pitch-synthesis rendering interface.
//!
//! The [`Renderer`] trait decouples the synthesis chain from callers; a new renderer implements
//! the trait and registers here. `get_processor()` returns a unified `ClipProcessor` covering
//! pitch synthesis, time stretching and all vocoder parameter curves.

pub mod chain;
pub mod common_params;
pub mod hifigan;
pub mod progress;
mod traits;
mod utils;
pub mod world;

// The cfg of the vslib processor must match `mod vslib` in `lib.rs` verbatim: it uses the FFI
// declarations of `crate::vslib`, whose `#[link]` is only satisfied on x86_64-Windows by
// `build.rs`. A missing `target_arch` would break linking on ARM64.
#[cfg(all(feature = "vslib", target_os = "windows", target_arch = "x86_64"))]
pub mod vslib_processor;

pub use chain::ProcessingStage;
pub use chain::HIFIGAN_SEPARATION_PARAM_ID;
#[allow(unused_imports)]
pub use chain::{ProcessorChain, StageContext};
pub use traits::{ClipProcessContext, ClipProcessor, ParamDescriptor, ParamKind, Renderer};
#[allow(unused_imports)]
pub use traits::{ProcessorCapabilities, RenderContext, RendererCapabilities};
#[allow(unused_imports)]
pub use utils::{clip_midi_at_time, edit_midi_at_time_or_none, pitch_curve_is_renderable};

use crate::state::SynthPipelineKind;

static WORLD_RENDERER: world::WorldRenderer = world::WorldRenderer;
static HIFIGAN_RENDERER: hifigan::HiFiGanRenderer = hifigan::HiFiGanRenderer;
#[cfg(all(feature = "vslib", target_os = "windows", target_arch = "x86_64"))]
static VSLIB_RENDERER: vslib_processor::VslibRenderer = vslib_processor::VslibRenderer;

/// Returns the static renderer instance for a [`SynthPipelineKind`].
pub fn get_renderer(kind: SynthPipelineKind) -> &'static dyn Renderer {
    match kind {
        SynthPipelineKind::WorldVocoder => &WORLD_RENDERER,
        SynthPipelineKind::NsfHifiganOnnx => &HIFIGAN_RENDERER,
        #[cfg(all(feature = "vslib", target_os = "windows", target_arch = "x86_64"))]
        SynthPipelineKind::VocalShifterVslib => &VSLIB_RENDERER,
        // Other platforms (incl. Windows ARM64): the vslib variant exists without a native backend
        // and falls back to the project default HiFiGAN (`#[default]` of `PitchAnalysisAlgo`).
        // This is only the renderer-layer fallback; with the feature off `from_track_algo` never
        // yields this kind (pitch edit treats it as Bypass), so the two fallbacks differ.
        #[cfg(all(
            feature = "vslib",
            not(all(target_os = "windows", target_arch = "x86_64"))
        ))]
        SynthPipelineKind::VocalShifterVslib => &HIFIGAN_RENDERER,
    }
}

pub fn all_renderers() -> Vec<&'static dyn Renderer> {
    vec![&WORLD_RENDERER, &HIFIGAN_RENDERER]
}

/// Creates the [`ClipProcessor`] for a kind: a [`ProcessorChain`] for World / HiFiGAN, a
/// [`VslibProcessor`] for vslib (needs `feature = "vslib"`).
pub fn get_processor(kind: SynthPipelineKind) -> Box<dyn ClipProcessor> {
    match kind {
        SynthPipelineKind::WorldVocoder => Box::new(chain::world_chain()),
        SynthPipelineKind::NsfHifiganOnnx => Box::new(chain::hifigan_chain()),
        #[cfg(all(feature = "vslib", target_os = "windows", target_arch = "x86_64"))]
        SynthPipelineKind::VocalShifterVslib => Box::new(vslib_processor::VslibProcessor),
        #[cfg(all(
            feature = "vslib",
            not(all(target_os = "windows", target_arch = "x86_64"))
        ))]
        SynthPipelineKind::VocalShifterVslib => Box::new(chain::hifigan_chain()),
    }
}

pub fn processor_handles_time_stretch(kind: SynthPipelineKind, compose_enabled: bool) -> bool {
    if !compose_enabled {
        return false;
    }
    match kind {
        SynthPipelineKind::NsfHifiganOnnx => crate::time_stretch::should_use_hifigan_mel_stretch(),
        _ => get_processor(kind).capabilities().handles_time_stretch,
    }
}

/// Editable automation/static parameters of an algorithm: shared mix-level ones first, then the
/// algorithm-specific ones. The single public definition of the parameter set.
pub fn all_param_descriptors(kind: SynthPipelineKind) -> Vec<ParamDescriptor> {
    let mut out = common_params::common_mix_params().to_vec();
    out.extend(get_processor(kind).param_descriptors());
    out
}

pub fn get_param_descriptor(kind: SynthPipelineKind, param_id: &str) -> Option<ParamDescriptor> {
    all_param_descriptors(kind)
        .into_iter()
        .find(|descriptor| descriptor.id == param_id)
}

pub fn automation_curve_default_value(kind: SynthPipelineKind, param_id: &str) -> Option<f32> {
    match get_param_descriptor(kind, param_id)?.kind {
        ParamKind::AutomationCurve { default_value, .. } => Some(default_value),
        _ => None,
    }
}

pub fn static_enum_default_value(kind: SynthPipelineKind, param_id: &str) -> Option<i32> {
    match get_param_descriptor(kind, param_id)?.kind {
        ParamKind::StaticEnum { default_value, .. } => Some(default_value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::processor_handles_time_stretch;
    use crate::state::SynthPipelineKind;
    use crate::time_stretch::{update_runtime_stretch_settings, UserStretchAlgorithm};

    #[test]
    fn hifigan_mel_stretch_requires_compose_enabled() {
        update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, true, None, None);
        assert!(!processor_handles_time_stretch(
            SynthPipelineKind::NsfHifiganOnnx,
            false,
        ));
        assert!(processor_handles_time_stretch(
            SynthPipelineKind::NsfHifiganOnnx,
            true,
        ));
    }
}
