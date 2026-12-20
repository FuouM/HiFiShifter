//! Vocoder parameter capability query: `get_processor_params(algo)` returns the parameter
//! descriptors an algorithm supports (common mix-level volume / pan / dyn plus the
//! algorithm-specific ones, see `renderer::all_param_descriptors`); the frontend renders its
//! parameter panel from them.

use crate::renderer::ParamKind;
use serde::Serialize;

// ─── Serializable DTOs ────────────────────────────────────────────────────────

/// Parameter kind (serialized to the frontend).
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ParamKindDto {
    AutomationCurve {
        unit: &'static str,
        default_value: f32,
        min_value: f32,
        max_value: f32,
    },
    StaticEnum {
        options: Vec<(&'static str, i32)>,
        default_value: i32,
    },
}

/// Parameter descriptor (serialized to the frontend).
#[derive(Debug, Serialize)]
pub struct ParamDescriptorDto {
    pub id: &'static str,
    pub display_name: &'static str,
    pub group: &'static str,
    pub kind: ParamKindDto,
}

// ─── Command ──────────────────────────────────────────────────────────────────

/// Lists the editable parameter descriptors of an algorithm.
///
/// `algo` is the algorithm id, e.g. "world_dll", "nsf_hifigan_onnx", "vslib", "none".
/// Returns the common mix-level parameters (volume / pan / dyn) plus every
/// [`ParamDescriptor`] of that algorithm chain. The pitch panel is not in the list; the
/// frontend always shows it.
pub fn get_processor_params(algo: String) -> Vec<ParamDescriptorDto> {
    let kind = algo_to_kind(&algo);
    crate::renderer::all_param_descriptors(kind)
        .into_iter()
        .map(|d| ParamDescriptorDto {
            id: d.id,
            display_name: d.display_name,
            group: d.group,
            kind: match d.kind {
                ParamKind::AutomationCurve {
                    unit,
                    default_value,
                    min_value,
                    max_value,
                } => ParamKindDto::AutomationCurve {
                    unit,
                    default_value,
                    min_value,
                    max_value,
                },
                ParamKind::StaticEnum {
                    options,
                    default_value,
                } => ParamKindDto::StaticEnum {
                    options: options.to_vec(),
                    default_value,
                },
            },
        })
        .collect()
}

/// Maps the frontend algorithm string to `SynthPipelineKind`.
///
/// Reuses [`PitchAnalysisAlgo::from_id`] + [`SynthPipelineKind::from_track_algo`] so unknown
/// values fall back to the default algorithm exactly like the track header does.
fn algo_to_kind(algo: &str) -> crate::state::SynthPipelineKind {
    use crate::state::{PitchAnalysisAlgo, SynthPipelineKind};
    SynthPipelineKind::from_track_algo(&PitchAnalysisAlgo::from_id(algo))
}
