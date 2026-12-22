//! Child-track offset parameters and default/reference values for parameter curves.

const CHILD_PITCH_OFFSET_CENTS_PREFIX: &str = "child_pitch_offset_cents@";
const CHILD_PITCH_OFFSET_DEGREES_PREFIX: &str = "child_pitch_offset_degrees@";
const CHILD_FORMANT_OFFSET_CENTS_PREFIX: &str = "child_formant_offset_cents@";
const CHILD_PITCH_OFFSET_CENTS_DEFAULT: f32 = 0.0;
const CHILD_PITCH_OFFSET_DEGREES_INTERNAL_DEFAULT: f32 = 0.0;
const CHILD_FORMANT_OFFSET_CENTS_DEFAULT: f32 = 0.0;
pub(super) const CHILD_FORMANT_OFFSET_CENTS_RANGE: (f32, f32) = (-2400.0, 2400.0);

#[derive(Clone, Copy)]
pub(super) enum ChildPitchOffsetParamMode {
    Cents,
    Degrees,
    Formant,
}

#[derive(Clone, Copy)]
pub(super) struct ChildPitchOffsetParamSpec<'a> {
    pub(super) mode: ChildPitchOffsetParamMode,
    pub(super) track_id: &'a str,
}

pub(super) fn parse_child_pitch_offset_param(param: &str) -> Option<ChildPitchOffsetParamSpec<'_>> {
    if let Some(track_id) = param.strip_prefix(CHILD_PITCH_OFFSET_CENTS_PREFIX) {
        if !track_id.is_empty() {
            return Some(ChildPitchOffsetParamSpec {
                mode: ChildPitchOffsetParamMode::Cents,
                track_id,
            });
        }
    }
    if let Some(track_id) = param.strip_prefix(CHILD_PITCH_OFFSET_DEGREES_PREFIX) {
        if !track_id.is_empty() {
            return Some(ChildPitchOffsetParamSpec {
                mode: ChildPitchOffsetParamMode::Degrees,
                track_id,
            });
        }
    }
    if let Some(track_id) = param.strip_prefix(CHILD_FORMANT_OFFSET_CENTS_PREFIX) {
        if !track_id.is_empty() {
            return Some(ChildPitchOffsetParamSpec {
                mode: ChildPitchOffsetParamMode::Formant,
                track_id,
            });
        }
    }
    None
}

fn resolve_child_pitch_offset_curve_default_value(
    timeline: &crate::state::TimelineState,
    param: &str,
) -> Option<f32> {
    let spec = parse_child_pitch_offset_param(param)?;
    let track = timeline
        .tracks
        .iter()
        .find(|track| track.id == spec.track_id)?;
    track.parent_id.as_ref()?;

    match spec.mode {
        ChildPitchOffsetParamMode::Cents => Some(CHILD_PITCH_OFFSET_CENTS_DEFAULT),
        ChildPitchOffsetParamMode::Degrees => Some(CHILD_PITCH_OFFSET_DEGREES_INTERNAL_DEFAULT),
        ChildPitchOffsetParamMode::Formant => Some(CHILD_FORMANT_OFFSET_CENTS_DEFAULT),
    }
}

pub fn resolve_extra_curve_default_value(
    kind: crate::state::SynthPipelineKind,
    param: &str,
) -> f32 {
    crate::renderer::automation_curve_default_value(kind, param).unwrap_or(0.0)
}

/// What to fill when a parameter has "no data" (range fill, shift padding, out-of-range frames
/// requested by the frontend). It differs from `resolve_extra_curve_default_value` only for
/// `dyn`; see `common_params::automation_curve_pad_value`.
fn resolve_extra_curve_pad_value(kind: crate::state::SynthPipelineKind, param: &str) -> f32 {
    crate::renderer::common_params::automation_curve_pad_value(kind, param)
}

fn resolve_param_reference_value(kind: crate::state::SynthPipelineKind, param: &str) -> f32 {
    match param {
        "pitch" => 0.0,
        "tension" => 0.0,
        // Write-path reference value = pad value: for `dyn` the "follow original" sentinel (-1),
        // not the descriptor default 1.0 (which would read no-data frames as "flatten to
        // reference").
        _ => resolve_extra_curve_pad_value(kind, param),
    }
}

pub(super) fn resolve_param_reference_value_with_timeline(
    timeline: &crate::state::TimelineState,
    kind: crate::state::SynthPipelineKind,
    param: &str,
) -> f32 {
    resolve_child_pitch_offset_curve_default_value(timeline, param)
        .unwrap_or_else(|| resolve_param_reference_value(kind, param))
}

pub(super) fn resolve_param_reference_kind(param: &str) -> crate::models::ParamReferenceKind {
    match param {
        "pitch" | "dyn" => crate::models::ParamReferenceKind::SourceCurve,
        _ => crate::models::ParamReferenceKind::DefaultValue,
    }
}

pub(super) fn resolve_extra_curve_frame_pair(
    curve: Option<&[f32]>,
    default_value: f32,
    idx: usize,
) -> (f32, f32) {
    let edit_value = curve
        .and_then(|values| values.get(idx))
        .copied()
        .unwrap_or(default_value);
    (default_value, edit_value)
}

pub(super) fn resolve_static_param_default_value(
    kind: crate::state::SynthPipelineKind,
    param: &str,
) -> f64 {
    crate::renderer::static_enum_default_value(kind, param)
        .map(|value| value as f64)
        .unwrap_or(0.0)
}
