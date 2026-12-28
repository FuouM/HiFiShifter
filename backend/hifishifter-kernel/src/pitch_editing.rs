//! Pitch edit decisions and per-clip rendering glue (effect gates, stretch, export offsets).
//!
//! Design notes: docs/backend/hifishifter-kernel/pitch_editing.md

use crate::param_defaults::extra_param_enabled;
use crate::pitch_analysis::{cache, curve};
use crate::state::{PitchAnalysisAlgo, SynthPipelineKind, TimelineState};
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    static MONO_SCRATCH: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

fn pitch_edit_algo_from_env() -> Option<String> {
    crate::env_config::pitch_edit_algo()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PitchEditAlgorithm {
    WorldVocoder,
    NsfHifiganOnnx,
    #[cfg(feature = "vslib")]
    VocalShifterVslib,
    Bypass,
}

#[derive(Debug, Clone)]
pub struct PitchCurvesSnapshot<'a> {
    pub frame_period_ms: f64,
    pub pitch_orig: &'a [f32],
    pub pitch_edit: &'a [f32],
}

impl<'a> PitchCurvesSnapshot<'a> {
    pub fn midi_at_time(&self, abs_time_sec: f64) -> f64 {
        if !(abs_time_sec.is_finite() && abs_time_sec >= 0.0) {
            return 0.0;
        }

        let inv_fp = 1000.0 / self.frame_period_ms.max(0.1);
        let idx_f = abs_time_sec * inv_fp;
        if !(idx_f.is_finite() && idx_f >= 0.0) {
            return 0.0;
        }
        let i0 = idx_f.floor() as isize;
        if i0 < 0 {
            return 0.0;
        }
        let i0 = i0 as usize;
        let len = self.pitch_orig.len().min(self.pitch_edit.len().max(1));
        if i0 >= len {
            return 0.0;
        }
        let i1 = (i0 + 1).min(len.saturating_sub(1));
        let frac = (idx_f - (i0 as f64)).clamp(0.0, 1.0);

        let orig0 = self.pitch_orig.get(i0).copied().unwrap_or(0.0) as f64;
        let orig1 = self.pitch_orig.get(i1).copied().unwrap_or(0.0) as f64;
        let edit0 = self.pitch_edit.get(i0).copied().unwrap_or(0.0) as f64;
        let edit1 = self.pitch_edit.get(i1).copied().unwrap_or(0.0) as f64;

        // For ONNX, `pitch_edit` is treated as an absolute target MIDI curve.
        // Allow it to work even when `pitch_orig` is missing (all zeros).
        let mut base0 = if edit0.is_finite() && edit0 > 0.0 {
            edit0
        } else {
            orig0
        };
        let mut base1 = if edit1.is_finite() && edit1 > 0.0 {
            edit1
        } else {
            orig1
        };

        if !(base0.is_finite() && base0 > 0.0) && (base1.is_finite() && base1 > 0.0) {
            base0 = base1;
        }
        if !(base1.is_finite() && base1 > 0.0) && (base0.is_finite() && base0 > 0.0) {
            base1 = base0;
        }
        if !(base0.is_finite() && base0 > 0.0 && base1.is_finite() && base1 > 0.0) {
            return 0.0;
        }

        let v = base0 + (base1 - base0) * frac;
        if v.is_finite() {
            v
        } else {
            0.0
        }
    }

    pub fn is_voiced_at_time(&self, abs_time_sec: f64) -> bool {
        let fp = self.frame_period_ms.max(0.1);
        let idx = ((abs_time_sec.max(0.0) * 1000.0) / fp).round().max(0.0) as usize;
        let orig = self.pitch_orig.get(idx).copied().unwrap_or(0.0);
        let edit = self.pitch_edit.get(idx).copied().unwrap_or(0.0);
        (orig.is_finite() && orig > 0.0) || (edit.is_finite() && edit > 0.0)
    }
}

pub fn selected_pitch_curves_snapshot<'a>(
    timeline: &'a TimelineState,
) -> Option<PitchCurvesSnapshot<'a>> {
    let selected = timeline
        .selected_track_id
        .clone()
        .or_else(|| timeline.tracks.first().map(|t| t.id.clone()))
        .unwrap_or_default();
    let root = timeline.resolve_root_track_id(&selected)?;

    let entry = timeline.params_by_root_track.get(&root)?;
    Some(PitchCurvesSnapshot {
        frame_period_ms: entry.frame_period_ms.max(0.1),
        pitch_orig: &entry.pitch_orig,
        pitch_edit: &entry.pitch_edit,
    })
}

fn pitch_edit_backend_available_for_algo(algo: PitchEditAlgorithm) -> bool {
    match algo {
        PitchEditAlgorithm::WorldVocoder => crate::world_vocoder::is_available(),
        PitchEditAlgorithm::NsfHifiganOnnx => crate::nsf_hifigan_onnx::is_available(),
        #[cfg(feature = "vslib")]
        PitchEditAlgorithm::VocalShifterVslib => true,
        PitchEditAlgorithm::Bypass => true,
    }
}

fn pitch_edit_backend_available_for_track(track: &crate::state::Track) -> bool {
    let algo = PitchEditAlgorithm::from_track_algo(&track.pitch_analysis_algo);
    pitch_edit_backend_available_for_algo(algo)
}

fn curve_differs_from_default_in_range(
    curve: Option<&[f32]>,
    frame_period_ms: f64,
    start_sec: f64,
    end_sec: f64,
    default_value: f32,
) -> bool {
    curve_differs_from_default_in_range_with_tolerance(
        curve,
        frame_period_ms,
        start_sec,
        end_sec,
        default_value,
        1e-3,
    )
}

fn curve_differs_from_default_in_range_with_tolerance(
    curve: Option<&[f32]>,
    frame_period_ms: f64,
    start_sec: f64,
    end_sec: f64,
    default_value: f32,
    tolerance: f32,
) -> bool {
    let Some(curve) = curve else {
        return false;
    };
    if curve.is_empty() {
        return false;
    }

    let fp = frame_period_ms.max(0.1);
    let start_idx = ((start_sec.max(0.0) * 1000.0) / fp).floor().max(0.0) as usize;
    let end_idx = ((end_sec.max(start_sec) * 1000.0) / fp).ceil().max(0.0) as usize;
    let lo = start_idx.min(curve.len());
    let hi = end_idx.min(curve.len());
    curve[lo..hi]
        .iter()
        .any(|value| (value - default_value).abs() >= tolerance)
}

pub fn hifigan_tension_curve_for_clip<'a>(
    entry: &'a crate::state::TrackParamsState,
    clip: &'a crate::state::Clip,
) -> Option<&'a [f32]> {
    clip.extra_curves
        .as_ref()
        .and_then(|curves| curves.get("hifigan_tension"))
        .or_else(|| entry.extra_curves.get("hifigan_tension"))
        .map(|v| v.as_slice())
}

/// Whether the tension curve is active inside the clip interval (decision side: pre-render,
/// external stretch, export cache reuse; it does not apply tension). Curve keys stripped when
/// the breath separation switch is off (not `formant_shift_cents`); see the design notes page.
pub const HIFIGAN_SEPARATION_GATED_CURVES: [&str; 3] =
    ["breath_gain", "hifigan_tension", "hifigan_growl"];

/// Track-level HiFiGAN curves stripped when Compose is off (the user hears the original audio).
/// Volume, pan and dynamics are mix-level and deliberately not gated by Compose.
pub const HIFIGAN_COMPOSE_GATED_CURVES: [&str; 3] =
    ["breath_gain", "hifigan_tension", "formant_shift_cents"];

/// Growl, stripped when Compose is off in addition (keeps the three-curve contract above).
const HIFIGAN_COMPOSE_GATED_GROWL: &str = "hifigan_growl";

/// Strip curves by the Compose and breath separation switches; returns the set dispatched to
/// the processor. Compose off strips [`HIFIGAN_COMPOSE_GATED_CURVES`] and `hifigan_growl`;
/// separation off strips [`HIFIGAN_SEPARATION_GATED_CURVES`]. The common case returns
/// [`std::borrow::Cow::Borrowed`] with zero clones.
pub fn gate_hifigan_effect_curves<'a>(
    curves: &'a HashMap<String, Vec<f32>>,
    extra_params: &HashMap<String, f64>,
    compose_enabled: bool,
) -> std::borrow::Cow<'a, HashMap<String, Vec<f32>>> {
    let gated: &[&str] = if !compose_enabled {
        // A one-off slice would allocate; strip in two stages, the common case stays Borrowed.
        if curves.contains_key(HIFIGAN_COMPOSE_GATED_GROWL) {
            let mut stripped = curves.clone();
            for key in HIFIGAN_COMPOSE_GATED_CURVES {
                stripped.remove(key);
            }
            stripped.remove(HIFIGAN_COMPOSE_GATED_GROWL);
            return std::borrow::Cow::Owned(stripped);
        }
        &HIFIGAN_COMPOSE_GATED_CURVES
    } else if extra_param_enabled(extra_params, crate::renderer::HIFIGAN_SEPARATION_PARAM_ID) {
        return std::borrow::Cow::Borrowed(curves);
    } else {
        &HIFIGAN_SEPARATION_GATED_CURVES
    };
    if !gated.iter().any(|k| curves.contains_key(*k)) {
        return std::borrow::Cow::Borrowed(curves);
    }
    let mut stripped = curves.clone();
    for key in gated {
        stripped.remove(*key);
    }
    std::borrow::Cow::Owned(stripped)
}

pub fn hifigan_tension_active_for_clip(
    entry: &crate::state::TrackParamsState,
    clip: &crate::state::Clip,
    clip_start_sec: f64,
) -> bool {
    // Switch off: never active. Clip-level extra_params win.
    let extra_params = clip.extra_params.as_ref().unwrap_or(&entry.extra_params);
    if !extra_param_enabled(extra_params, crate::renderer::HIFIGAN_SEPARATION_PARAM_ID) {
        return false;
    }

    let curve = hifigan_tension_curve_for_clip(entry, clip);
    curve_differs_from_default_in_range(
        curve,
        entry.frame_period_ms.max(0.1),
        clip_start_sec,
        clip_start_sec + clip.length_sec.max(0.0),
        0.0,
    )
}

/// Whether the growl curve is active inside the clip interval (decision side, like
/// [`hifigan_tension_active_for_clip`]).
pub fn hifigan_growl_active_for_clip(
    entry: &crate::state::TrackParamsState,
    clip: &crate::state::Clip,
    clip_start_sec: f64,
) -> bool {
    let extra_params = clip.extra_params.as_ref().unwrap_or(&entry.extra_params);
    if !extra_param_enabled(extra_params, crate::renderer::HIFIGAN_SEPARATION_PARAM_ID) {
        return false;
    }
    curve_differs_from_default_in_range(
        extra_curve_for_clip(entry, clip, "hifigan_growl"),
        entry.frame_period_ms.max(0.1),
        clip_start_sec,
        clip_start_sec + clip.length_sec.max(0.0),
        0.0,
    )
}

/// Whether the clip takes the breath (HNSEP + noise stem) render path: the single implementation
/// shared by preview rendering and the export cache-reuse gate. Needs the NSF-HiGAN renderer and
/// `extra_params.breath_enabled` (clip override first).
pub fn clip_breath_active(timeline: &TimelineState, clip: &crate::state::Clip) -> bool {
    let Some(clip_root) = timeline.resolve_root_track_id(&clip.track_id) else {
        return false;
    };
    let breath_capable = timeline
        .tracks
        .iter()
        .find(|track| track.id == clip_root)
        .map(|track| {
            matches!(
                SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo),
                SynthPipelineKind::NsfHifiganOnnx
            )
        })
        .unwrap_or(false);
    if !breath_capable {
        return false;
    }
    let effective_extra_params = clip.extra_params.as_ref().or_else(|| {
        timeline
            .params_by_root_track
            .get(&clip_root)
            .map(|entry| &entry.extra_params)
    });
    effective_extra_params
        .map(|params| extra_param_enabled(params, "breath_enabled"))
        .unwrap_or(false)
}

/// Resolve an extra_curve, clip-level override first and track level as fallback.
pub fn extra_curve_for_clip<'a>(
    entry: &'a crate::state::TrackParamsState,
    clip: &'a crate::state::Clip,
    param_id: &str,
) -> Option<&'a [f32]> {
    clip.extra_curves
        .as_ref()
        .and_then(|curves| curves.get(param_id))
        .or_else(|| entry.extra_curves.get(param_id))
        .map(|v| v.as_slice())
}

/// Common volume curve (new key `volume`, legacy `hifigan_volume` accepted).
pub fn common_volume_curve_for_clip<'a>(
    entry: &'a crate::state::TrackParamsState,
    clip: &'a crate::state::Clip,
) -> Option<&'a [f32]> {
    extra_curve_for_clip(entry, clip, "volume")
        .or_else(|| extra_curve_for_clip(entry, clip, "hifigan_volume"))
}

/// Common pan curve.
pub fn common_pan_curve_for_clip<'a>(
    entry: &'a crate::state::TrackParamsState,
    clip: &'a crate::state::Clip,
) -> Option<&'a [f32]> {
    extra_curve_for_clip(entry, clip, "pan")
}

/// Common dynamics curve (DYN, the user-drawn **target level**), in **stored form**: it may
/// contain `DYN_FOLLOW_ORIG` (-1) sentinels. Audio paths must first call
/// [`crate::renderer::common_params::resolve_dyn_sentinels_for_audio`] (interpolating through a
/// sentinel drops to silence).
pub fn common_dyn_curve_for_clip<'a>(
    entry: &'a crate::state::TrackParamsState,
    clip: &'a crate::state::Clip,
) -> Option<&'a [f32]> {
    extra_curve_for_clip(entry, clip, crate::param_defaults::DYN_PARAM_ID)
}

/// Original level baseline (`dyn_orig`, track-level); None while not ready (gain degrades to 1.0).
pub fn dyn_orig_curve_for_clip<'a>(
    entry: &'a crate::state::TrackParamsState,
    _clip: &'a crate::state::Clip,
) -> Option<&'a [f32]> {
    if entry.dyn_orig.is_empty() {
        return None;
    }
    Some(entry.dyn_orig.as_slice())
}

/// Always false: volume/pan/dynamics are mix-level parameters applied by the audio engine's mix
/// stage; no processor may apply them again (double gain/pan).
#[inline]
pub fn processor_bakes_common_mix_curves(_kind: SynthPipelineKind) -> bool {
    false
}

#[cfg(feature = "vslib")]
fn vslib_curve_active_for_clip(
    entry: &crate::state::TrackParamsState,
    clip: &crate::state::Clip,
    clip_start_sec: f64,
) -> bool {
    // Only vslib-specific parameters trigger pre-render; volume / pan / dyn are applied by the
    // mix stage and must not trigger re-synthesis.
    let defaults: &[(&str, f32)] = &[("formant_shift_cents", 0.0), ("breathiness", 0.0)];
    defaults.iter().any(|&(key, default)| {
        let curve = extra_curve_for_clip(entry, clip, key);
        curve_differs_from_default_in_range(
            curve,
            entry.frame_period_ms.max(0.1),
            clip_start_sec,
            clip_start_sec + clip.length_sec.max(0.0),
            default,
        )
    })
}

fn track_requests_extra_processing(
    algo: PitchEditAlgorithm,
    entry: &crate::state::TrackParamsState,
    clip: &crate::state::Clip,
    // Consumed only by the vslib branch; kept in builds without vslib for a uniform call surface.
    _clip_start_sec: f64,
) -> bool {
    match algo {
        PitchEditAlgorithm::NsfHifiganOnnx => {
            let extra_params = clip.extra_params.as_ref().unwrap_or(&entry.extra_params);
            extra_param_enabled(extra_params, "breath_enabled")
        }
        #[cfg(feature = "vslib")]
        PitchEditAlgorithm::VocalShifterVslib => {
            vslib_curve_active_for_clip(entry, clip, _clip_start_sec)
        }
        _ => false,
    }
}

pub fn hifigan_formant_shift_curve_for_clip<'a>(
    entry: &'a crate::state::TrackParamsState,
    clip: &'a crate::state::Clip,
) -> Option<&'a [f32]> {
    clip.extra_curves
        .as_ref()
        .and_then(|curves| curves.get("formant_shift_cents"))
        .or_else(|| entry.extra_curves.get("formant_shift_cents"))
        .map(|v| v.as_slice())
}

pub fn hifigan_formant_shift_active_for_clip(
    entry: &crate::state::TrackParamsState,
    clip: &crate::state::Clip,
    clip_start_sec: f64,
) -> bool {
    let curve = hifigan_formant_shift_curve_for_clip(entry, clip);
    curve_differs_from_default_in_range_with_tolerance(
        curve,
        entry.frame_period_ms.max(0.1),
        clip_start_sec,
        clip_start_sec + clip.length_sec.max(0.0),
        0.0,
        0.5,
    )
}

/// Effective flags of the track-level HiFiGAN effects (breath / tension / growl / formant).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct HifiganEffectFlags {
    breath: bool,
    tension: bool,
    formant: bool,
    growl: bool,
}

impl HifiganEffectFlags {
    /// Whether any track-level effect is in effect.
    fn any(self) -> bool {
        self.breath || self.tension || self.formant || self.growl
    }
}

/// Effective flags of the track-level HiFiGAN effects with the Compose gate applied (Compose
/// off: always false). One place so the pre-stretch, per-segment and whole-clip decisions agree;
/// child-track formant offsets are not included (callers add them).
fn hifigan_effect_flags(
    algo: PitchEditAlgorithm,
    track: &crate::state::Track,
    entry: &crate::state::TrackParamsState,
    clip: &crate::state::Clip,
    clip_start_sec: f64,
) -> HifiganEffectFlags {
    if !matches!(algo, PitchEditAlgorithm::NsfHifiganOnnx) || !track.compose_enabled {
        return HifiganEffectFlags::default();
    }
    HifiganEffectFlags {
        breath: track_requests_extra_processing(algo, entry, clip, clip_start_sec),
        tension: hifigan_tension_active_for_clip(entry, clip, clip_start_sec),
        formant: hifigan_formant_shift_active_for_clip(entry, clip, clip_start_sec),
        growl: hifigan_growl_active_for_clip(entry, clip, clip_start_sec),
    }
}

/// Whether the clip's Mel Stretch should be consumed inside the processor. Callers must use this
/// before skipping external stretching. Purely static: backend failures are covered by the
/// external-stretch fallback in [`maybe_apply_pitch_edit_to_clip_segment`].
pub fn processor_should_handle_stretch(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
) -> bool {
    let Some(root_id) = timeline.resolve_root_track_id(&clip.track_id) else {
        return false;
    };
    let Some((track, entry)) = root_pitch_edit_state(timeline, &root_id) else {
        return false;
    };
    let algo = PitchEditAlgorithm::from_track_algo(&track.pitch_analysis_algo);
    if matches!(algo, PitchEditAlgorithm::Bypass) {
        return false;
    }
    let fx = hifigan_effect_flags(algo, track, entry, clip, clip.start_sec.max(0.0));
    let child_formant_offset =
        active_child_formant_offset_config(timeline, &clip.track_id).is_some();
    let effect_processing =
        matches!(algo, PitchEditAlgorithm::NsfHifiganOnnx) && (fx.any() || child_formant_offset);
    let rate = (clip.playback_rate as f64).max(1e-6);
    crate::renderer::processor_handles_time_stretch(
        algo.into_kind(),
        track.compose_enabled || entry.has_pitch_adjustment_active || effect_processing,
    ) && ((rate - 1.0).abs() > 1e-6 || effect_processing)
}

impl PitchEditAlgorithm {
    fn into_kind(self) -> SynthPipelineKind {
        match self {
            Self::WorldVocoder => SynthPipelineKind::WorldVocoder,
            Self::NsfHifiganOnnx => SynthPipelineKind::NsfHifiganOnnx,
            #[cfg(feature = "vslib")]
            Self::VocalShifterVslib => SynthPipelineKind::VocalShifterVslib,
            Self::Bypass => SynthPipelineKind::WorldVocoder,
        }
    }

    pub fn from_track_algo(algo: &PitchAnalysisAlgo) -> Self {
        if let Some(v) = pitch_edit_algo_from_env() {
            if matches!(v.as_str(), "nsf_hifigan" | "nsf_hifigan_onnx" | "onnx") {
                return Self::NsfHifiganOnnx;
            }
            if matches!(v.as_str(), "world" | "world_vocoder") {
                // fall through to track algo below
            }
        }
        // An unknown algorithm is the project default (see `PitchAnalysisAlgo::effective`).
        match algo.effective() {
            // `effective()` already normalized `Unknown` to the default; listed for exhaustiveness.
            PitchAnalysisAlgo::NsfHifiganOnnx | PitchAnalysisAlgo::Unknown => Self::NsfHifiganOnnx,
            PitchAnalysisAlgo::WorldDll => Self::WorldVocoder,
            #[cfg(feature = "vslib")]
            PitchAnalysisAlgo::VocalShifterVslib => Self::VocalShifterVslib,
            #[cfg(not(feature = "vslib"))]
            PitchAnalysisAlgo::VocalShifterVslib => Self::Bypass,
            PitchAnalysisAlgo::None => Self::Bypass,
        }
    }
}

pub fn selected_pitch_edit_algorithm(timeline: &TimelineState) -> PitchEditAlgorithm {
    let selected = timeline
        .selected_track_id
        .clone()
        .or_else(|| timeline.tracks.first().map(|t| t.id.clone()))
        .unwrap_or_default();
    let Some(root) = timeline.resolve_root_track_id(&selected) else {
        return PitchEditAlgorithm::Bypass;
    };

    let track = timeline.tracks.iter().find(|t| t.id == root);
    let Some(track) = track else {
        return PitchEditAlgorithm::Bypass;
    };

    PitchEditAlgorithm::from_track_algo(&track.pitch_analysis_algo)
}

#[cfg(test)]
mod tests;

fn semitone_ratio(semitones: f64) -> f64 {
    (2.0f64).powf(semitones / 12.0)
}

#[derive(Debug, Clone, Copy)]
enum ChildPitchOffsetParamMode {
    Cents,
    Degrees,
}

#[derive(Debug, Clone, Copy)]
struct ChildPitchOffsetLayer<'a> {
    cents: f64,
    degree_steps: f64,
    cents_curve: Option<&'a [f32]>,
    degree_steps_curve: Option<&'a [f32]>,
}

#[derive(Debug, Clone)]
struct ChildPitchOffsetConfig<'a> {
    layers: Vec<ChildPitchOffsetLayer<'a>>,
}

const CHILD_PITCH_OFFSET_CENTS_PREFIX: &str = "child_pitch_offset_cents@";
const CHILD_PITCH_OFFSET_DEGREES_PREFIX: &str = "child_pitch_offset_degrees@";
const CHILD_PITCH_OFFSET_CENTS_DEFAULT: f64 = 0.0;
const CHILD_PITCH_OFFSET_DEGREES_DEFAULT: f64 = 0.0;

fn child_pitch_offset_curve_key(mode: ChildPitchOffsetParamMode, track_id: &str) -> String {
    match mode {
        ChildPitchOffsetParamMode::Cents => {
            format!("{CHILD_PITCH_OFFSET_CENTS_PREFIX}{track_id}")
        }
        ChildPitchOffsetParamMode::Degrees => {
            format!("{CHILD_PITCH_OFFSET_DEGREES_PREFIX}{track_id}")
        }
    }
}

pub fn ordered_scale_semitone_offsets(scale_notes: &[u8]) -> Vec<i32> {
    if scale_notes.is_empty() {
        return vec![0, 2, 4, 5, 7, 9, 11];
    }
    let mut normalized: Vec<i32> = scale_notes.iter().map(|v| (v % 12) as i32).collect();
    normalized.sort_unstable();
    normalized.dedup();
    if normalized.is_empty() {
        return vec![0, 2, 4, 5, 7, 9, 11];
    }

    let mut out = Vec::with_capacity(normalized.len());
    let mut prev = i32::MIN;
    for mut value in normalized {
        while value <= prev {
            value += 12;
        }
        out.push(value);
        prev = value;
    }
    out
}

pub fn scale_degree_to_midi_integer(abs_degree: i32, offsets: &[i32]) -> f64 {
    let degree_count = offsets.len() as i32;
    if degree_count <= 0 {
        return 0.0;
    }
    let oct = abs_degree.div_euclid(degree_count);
    let idx = abs_degree.rem_euclid(degree_count) as usize;
    (oct * 12 + offsets[idx]) as f64
}

pub fn scale_degree_to_midi(abs_degree: f64, offsets: &[i32]) -> f64 {
    if !abs_degree.is_finite() {
        return 0.0;
    }
    let lower_degree = abs_degree.floor() as i32;
    let frac = abs_degree - lower_degree as f64;
    let lower = scale_degree_to_midi_integer(lower_degree, offsets);
    if frac <= 1e-9 {
        return lower;
    }
    let upper = scale_degree_to_midi_integer(lower_degree + 1, offsets);
    lower + (upper - lower) * frac
}

pub fn transpose_midi_by_scale_steps(midi: f64, degree_steps: f64, scale_notes: &[u8]) -> f64 {
    if !midi.is_finite() || degree_steps.abs() <= 1e-9 {
        return midi;
    }
    let offsets = ordered_scale_semitone_offsets(scale_notes);
    if offsets.is_empty() {
        return midi;
    }

    let degree_count = offsets.len() as i32;
    let base_oct = (midi / 12.0).floor() as i32;

    let mut lower: Option<(i32, f64)> = None;
    let mut upper: Option<(i32, f64)> = None;
    for oct in (base_oct - 3)..=(base_oct + 3) {
        for (idx, offset) in offsets.iter().enumerate() {
            let candidate_midi = (oct * 12 + *offset) as f64;
            let abs_degree = oct * degree_count + idx as i32;
            if candidate_midi <= midi && lower.map(|(_, v)| candidate_midi > v).unwrap_or(true) {
                lower = Some((abs_degree, candidate_midi));
            }
            if candidate_midi >= midi && upper.map(|(_, v)| candidate_midi < v).unwrap_or(true) {
                upper = Some((abs_degree, candidate_midi));
            }
        }
    }

    let (lower_degree, lower_midi) = lower.unwrap_or((0, midi));
    let (upper_degree, upper_midi) = upper.unwrap_or((lower_degree, lower_midi));
    let span = upper_midi - lower_midi;
    let ratio = if span.abs() <= 1e-9 {
        0.0
    } else {
        ((midi - lower_midi) / span).clamp(0.0, 1.0)
    };

    let target_lower = scale_degree_to_midi(lower_degree as f64 + degree_steps, &offsets);
    let target_upper = scale_degree_to_midi(upper_degree as f64 + degree_steps, &offsets);
    target_lower + (target_upper - target_lower) * ratio
}

fn active_child_pitch_offset_config<'a>(
    timeline: &'a TimelineState,
    clip_track_id: &str,
) -> Option<ChildPitchOffsetConfig<'a>> {
    let track = timeline
        .tracks
        .iter()
        .find(|track| track.id == clip_track_id)?;
    track.parent_id.as_ref()?;

    let root_track_id = timeline.resolve_root_track_id(clip_track_id)?;
    let entry = timeline.params_by_root_track.get(&root_track_id);

    let mut lineage_child_ids: Vec<&str> = Vec::new();
    let mut cursor = Some(clip_track_id);
    let mut safety = 0usize;
    while let Some(track_id) = cursor {
        let Some(node) = timeline.tracks.iter().find(|track| track.id == track_id) else {
            break;
        };
        if node.parent_id.is_none() {
            break;
        }
        lineage_child_ids.push(track_id);
        cursor = node.parent_id.as_deref();
        safety += 1;
        if safety > timeline.tracks.len() + 2 {
            break;
        }
    }

    if lineage_child_ids.is_empty() {
        return None;
    }

    lineage_child_ids.reverse();

    let frame_period_ms = entry.map(|state| state.frame_period_ms).unwrap_or(5.0);
    let mut has_effective = false;
    let mut layers: Vec<ChildPitchOffsetLayer<'a>> = Vec::with_capacity(lineage_child_ids.len());

    for track_id in lineage_child_ids {
        let cents_curve = entry
            .and_then(|state| {
                state.extra_curves.get(&child_pitch_offset_curve_key(
                    ChildPitchOffsetParamMode::Cents,
                    track_id,
                ))
            })
            .map(|v| v.as_slice());
        let degree_steps_curve = entry
            .and_then(|state| {
                state.extra_curves.get(&child_pitch_offset_curve_key(
                    ChildPitchOffsetParamMode::Degrees,
                    track_id,
                ))
            })
            .map(|v| v.as_slice());

        let static_cents = CHILD_PITCH_OFFSET_CENTS_DEFAULT;
        let static_degree_steps = CHILD_PITCH_OFFSET_DEGREES_DEFAULT;

        let has_cents_curve = curve_differs_from_default_in_range(
            cents_curve,
            frame_period_ms,
            0.0,
            f64::MAX,
            static_cents as f32,
        );
        let has_degree_curve = curve_differs_from_default_in_range(
            degree_steps_curve,
            frame_period_ms,
            0.0,
            f64::MAX,
            static_degree_steps as f32,
        );
        has_effective = has_effective || has_cents_curve || has_degree_curve;

        layers.push(ChildPitchOffsetLayer {
            cents: static_cents,
            degree_steps: static_degree_steps,
            cents_curve,
            degree_steps_curve,
        });
    }

    if !has_effective {
        return None;
    }

    Some(ChildPitchOffsetConfig { layers })
}

const CHILD_FORMANT_OFFSET_CENTS_PREFIX: &str = "child_formant_offset_cents@";
const CHILD_FORMANT_OFFSET_CENTS_DEFAULT: f32 = 0.0;
const CHILD_FORMANT_OFFSET_CENTS_RANGE: (f32, f32) = (-2400.0, 2400.0);

#[derive(Debug, Clone, Copy)]
struct ChildFormantOffsetLayer<'a> {
    curve: Option<&'a [f32]>,
}

#[derive(Debug, Clone)]
struct ChildFormantOffsetConfig<'a> {
    layers: Vec<ChildFormantOffsetLayer<'a>>,
}

fn child_formant_offset_curve_key(track_id: &str) -> String {
    format!("{CHILD_FORMANT_OFFSET_CENTS_PREFIX}{track_id}")
}

fn active_child_formant_offset_config<'a>(
    timeline: &'a TimelineState,
    clip_track_id: &str,
) -> Option<ChildFormantOffsetConfig<'a>> {
    let track = timeline
        .tracks
        .iter()
        .find(|track| track.id == clip_track_id)?;
    track.parent_id.as_ref()?;

    let root_track_id = timeline.resolve_root_track_id(clip_track_id)?;
    // Only vocoder chains with per-frame formant_shift_cents consume child formant offsets.
    let root_kind = timeline
        .tracks
        .iter()
        .find(|track| track.id == root_track_id)
        .map(|track| SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo))
        .unwrap_or(SynthPipelineKind::WorldVocoder);
    let supports_formant = matches!(root_kind, SynthPipelineKind::NsfHifiganOnnx) || {
        #[cfg(feature = "vslib")]
        {
            matches!(root_kind, SynthPipelineKind::VocalShifterVslib)
        }
        #[cfg(not(feature = "vslib"))]
        {
            false
        }
    };
    if !supports_formant {
        return None;
    }

    let entry = timeline.params_by_root_track.get(&root_track_id);

    // Collect the parent hierarchy upward (application order: root, parent, child).
    let mut lineage_child_ids: Vec<&str> = Vec::new();
    let mut cursor = Some(clip_track_id);
    let mut safety = 0usize;
    while let Some(track_id) = cursor {
        let Some(node) = timeline.tracks.iter().find(|track| track.id == track_id) else {
            break;
        };
        if node.parent_id.is_none() {
            break;
        }
        lineage_child_ids.push(track_id);
        cursor = node.parent_id.as_deref();
        safety += 1;
        if safety > timeline.tracks.len() + 2 {
            break;
        }
    }
    if lineage_child_ids.is_empty() {
        return None;
    }
    lineage_child_ids.reverse();

    let frame_period_ms = entry.map(|state| state.frame_period_ms).unwrap_or(5.0);
    let mut has_effective = false;
    let mut layers: Vec<ChildFormantOffsetLayer<'a>> = Vec::with_capacity(lineage_child_ids.len());

    for track_id in lineage_child_ids {
        let curve = entry
            .and_then(|state| {
                state
                    .extra_curves
                    .get(&child_formant_offset_curve_key(track_id))
            })
            .map(|v| v.as_slice());

        has_effective = has_effective
            || curve_differs_from_default_in_range_with_tolerance(
                curve,
                frame_period_ms,
                0.0,
                f64::MAX,
                CHILD_FORMANT_OFFSET_CENTS_DEFAULT,
                0.5,
            );
        layers.push(ChildFormantOffsetLayer { curve });
    }

    if !has_effective {
        return None;
    }
    Some(ChildFormantOffsetConfig { layers })
}

fn sample_child_formant_offset_cents(layer: &ChildFormantOffsetLayer<'_>, frame_idx: usize) -> f32 {
    layer
        .curve
        .and_then(|curve| curve.get(frame_idx).copied())
        .filter(|value| value.is_finite())
        .unwrap_or(CHILD_FORMANT_OFFSET_CENTS_DEFAULT)
}

/// The clip's effective formant offset curve (`formant_shift_cents` + accumulated
/// `child_formant_offset_cents@...`); None without child offsets.
pub fn build_clip_effective_formant_shift_curve(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
    entry: &crate::state::TrackParamsState,
    frame_count: usize,
) -> Option<Vec<f32>> {
    let cfg = active_child_formant_offset_config(timeline, &clip.track_id)?;
    let base_curve = extra_curve_for_clip(entry, clip, "formant_shift_cents");
    let mut out = vec![0.0f32; frame_count.max(1)];

    for (frame_idx, value) in out.iter_mut().enumerate() {
        let base = base_curve
            .and_then(|curve| curve.get(frame_idx).copied())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let mut total = base as f64;
        for layer in &cfg.layers {
            total += sample_child_formant_offset_cents(layer, frame_idx) as f64;
        }
        *value = total.clamp(
            CHILD_FORMANT_OFFSET_CENTS_RANGE.0 as f64,
            CHILD_FORMANT_OFFSET_CENTS_RANGE.1 as f64,
        ) as f32;
    }
    Some(out)
}

fn sample_child_offset_cents(layer: &ChildPitchOffsetLayer<'_>, frame_idx: usize) -> f64 {
    layer
        .cents_curve
        .and_then(|curve| curve.get(frame_idx).copied())
        .filter(|value| value.is_finite())
        .map(|value| value as f64)
        .unwrap_or(layer.cents)
}

fn sample_child_offset_degree_steps(layer: &ChildPitchOffsetLayer<'_>, frame_idx: usize) -> f64 {
    layer
        .degree_steps_curve
        .and_then(|curve| curve.get(frame_idx).copied())
        .filter(|value| value.is_finite())
        .map(|value| value as f64)
        .unwrap_or(layer.degree_steps)
}

fn apply_child_pitch_offset_to_midi(
    midi: f64,
    cfg: &ChildPitchOffsetConfig<'_>,
    frame_idx: usize,
    scale_notes: &[u8],
) -> f64 {
    if !(midi.is_finite() && midi > 0.0) {
        return 0.0;
    }

    let mut current = midi;
    for layer in &cfg.layers {
        let steps = sample_child_offset_degree_steps(layer, frame_idx);
        let cents = sample_child_offset_cents(layer, frame_idx);

        if steps.abs() > 1e-9 {
            current = transpose_midi_by_scale_steps(current, steps, scale_notes);
        }
        if cents.abs() > 1e-9 {
            current += cents / 100.0;
        }

        if !(current.is_finite() && current > 0.0) {
            return 0.0;
        }
    }

    current
}

/// Per-frame pitch offset samples for REAPER export (`compute_clip_export_pitch_offsets`).
#[derive(Debug, Clone)]
pub struct ExportPitchOffsetFrames {
    /// Per-frame absolute semitone offsets (take PITCHENV values); 0 = no pitch correction.
    pub offsets: Vec<f32>,
    /// Frames with a pitch on at least one side: `(pitch_orig > 0) || (pitch_edit > 0)`, as
    /// `PitchCurvesSnapshot::is_voiced_at_time` (change both together). Out-of-range frames are
    /// `false` on purpose.
    pub voiced: Vec<bool>,
}

/// Total pitch offset inside the clip time range (REAPER take PITCHENV values), aligned frame
/// by frame with rendering: `pitch_edit - pitch_orig` plus child-track degree/cent re-transforms
/// of the edited pitch (no clamping). Frames with `pitch_orig <= 0` or `pitch_edit <= 0` are 0;
/// bridging is [`compute_clip_take_pitch_offsets`]'s job. An empty `pitch_orig` falls back to
/// `pending_pitch_offset`; with neither, None.
pub fn compute_clip_export_pitch_offsets(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
) -> Option<ExportPitchOffsetFrames> {
    let (entry, start_frame, end_frame) = clip_export_frame_range(timeline, clip)?;
    let frame_period_ms = entry.frame_period_ms.max(0.1);
    let frame_count = end_frame - start_frame;

    let child_cfg = active_child_pitch_offset_config(timeline, &clip.track_id);
    let scale_segments = timeline.scale_segments();

    let mut offsets: Vec<f32> = Vec::with_capacity(frame_count);
    let mut voiced: Vec<bool> = Vec::with_capacity(frame_count);

    if entry.pitch_orig.is_empty() {
        // Unanalyzed: fall back to pending offsets (missing frames 0) and mark all frames
        // "defined" so filling is an identity transform.
        let pending = entry.pending_pitch_offset.as_ref()?;
        for frame_idx in start_frame..end_frame {
            let value = pending
                .get(frame_idx)
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(0.0);
            offsets.push(value);
            voiced.push(true);
        }
        debug_assert_eq!(offsets.len(), voiced.len());
        return Some(ExportPitchOffsetFrames { offsets, voiced });
    }

    let mut scale_cursor = ScaleSegmentsCursor::new(&scale_segments);
    for frame_idx in start_frame..end_frame {
        let orig = entry.pitch_orig.get(frame_idx).copied().unwrap_or(0.0) as f64;
        let edit_raw = entry.pitch_edit.get(frame_idx).copied().unwrap_or(0.0) as f64;
        let orig_defined = orig.is_finite() && orig > 0.0;
        let edit_defined = edit_raw.is_finite() && edit_raw > 0.0;
        // Definition: see `ExportPitchOffsetFrames::voiced` (a pitch on at least one side).
        voiced.push(orig_defined || edit_defined);
        // Original or current pitch 0: offset 0 (the renderer transforms no such frames).
        if !orig_defined || !edit_defined {
            offsets.push(0.0);
            continue;
        }
        let t_sec = (frame_idx as f64) * frame_period_ms / 1000.0;
        let effective = match child_cfg.as_ref() {
            Some(cfg) => {
                let scale_notes = scale_cursor.notes_at(t_sec);
                apply_child_pitch_offset_to_midi(edit_raw, cfg, frame_idx, scale_notes)
            }
            None => edit_raw,
        };
        if !effective.is_finite() || effective <= 0.0 {
            offsets.push(0.0);
            continue;
        }
        offsets.push((effective - orig) as f32);
    }

    debug_assert_eq!(offsets.len(), voiced.len());
    Some(ExportPitchOffsetFrames { offsets, voiced })
}

/// Export window (`frame_grid` positioning window) and its root track entry.
fn clip_export_frame_range<'a>(
    timeline: &'a TimelineState,
    clip: &crate::state::Clip,
) -> Option<(&'a crate::state::TrackParamsState, usize, usize)> {
    let root_track_id = timeline.resolve_root_track_id(&clip.track_id)?;
    let entry = timeline.params_by_root_track.get(&root_track_id)?;
    let frame_period_ms = entry.frame_period_ms.max(0.1);
    // The window equals the frames assembly wrote: the start must be `round` (`schedule.rs`
    // writes frame 0 at `round(start)`), not `floor`.
    let (start_frame, end_frame) =
        crate::frame_grid::clip_frame_window(clip.start_sec, clip.length_sec, frame_period_ms);
    Some((entry, start_frame, end_frame))
}

/// The single export-side entry: per-frame offsets + unvoiced frame filling (the renderer keeps
/// calling [`compute_clip_export_pitch_offsets`]). `energy` comes from `entry.dyn_orig`; when
/// missing pass `None` (hold), never pad with 0.
pub fn compute_clip_take_pitch_offsets(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
    policy: &crate::pitch_bridge::UnvoicedFillPolicy,
) -> Option<Vec<f32>> {
    let frames = compute_clip_export_pitch_offsets(timeline, clip)?;
    let (entry, start_frame, end_frame) = clip_export_frame_range(timeline, clip)?;
    let frame_count = end_frame - start_frame;
    // A length mismatch means "unknown" (partial `dyn_orig`): never pad with 0.
    let energy = entry
        .dyn_orig
        .get(start_frame..end_frame)
        .filter(|slice| !slice.is_empty() && slice.len() == frame_count);
    Some(crate::pitch_bridge::fill_unvoiced_offsets(
        &frames.offsets,
        &frames.voiced,
        energy,
        policy,
    ))
}

/// Export-side policy: config mode + frame-period conversion + environment A/B override.
pub fn take_pitch_fill_policy(frame_period_ms: f64) -> crate::pitch_bridge::UnvoicedFillPolicy {
    crate::pitch_bridge::UnvoicedFillPolicy::for_frame_period(
        crate::config::unvoiced_pitch_policy(),
        frame_period_ms,
    )
    .with_env_overrides()
}

pub fn build_clip_input_pitch_curve(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
    clip_start_sec: f64,
    frame_period_ms: f64,
    clip_playback_rate: f64,
    is_vslib: bool,
) -> Option<Vec<f32>> {
    let child_offset_cfg = active_child_pitch_offset_config(timeline, &clip.track_id);

    let timeline_midi_raw: Vec<f32> = if is_vslib {
        Vec::new()
    } else {
        let clip_pitch = cache::get_clip_pitch_midi_global(clip, frame_period_ms)?;

        // Non-Loop reverse: pass the real consumption window [se-len*r, se].
        let (trim_src_start, trim_src_end) = crate::state::clip_pitch_trim_window_sec(clip);
        let mut tm = curve::trim_and_resample_midi(
            &clip_pitch,
            frame_period_ms,
            trim_src_start,
            trim_src_end,
            clip_playback_rate,
            clip.length_sec.max(0.0),
            clip.loop_enabled,
            // Loop wrap period = full media duration; reverse wraps downward from source_end,
            // frame-aligned with the PCM order of build_loop_tiled_segment.
            crate::state::clip_source_media_duration_sec(clip),
            clip.reversed && clip.loop_enabled,
        );
        // Non-Loop reverse: flip the ascending-window result first (as midi_export / schedule do).
        if clip.reversed && !clip.loop_enabled {
            tm.reverse();
        }
        if tm.is_empty() {
            return None;
        }
        tm
    };

    let timeline_midi = if let Some(ref cfg) = child_offset_cfg {
        let fp = frame_period_ms.max(0.1);
        let start_idx = crate::frame_grid::frame_at_time(clip_start_sec, fp);
        // Tempo Map aware: resolve the effective scale per frame time (monotonic, uses a cursor).
        let scale_segments = timeline.scale_segments();
        let mut cursor = ScaleSegmentsCursor::new(&scale_segments);
        timeline_midi_raw
            .iter()
            .enumerate()
            .map(|(local_idx, &midi)| {
                let frame_idx = start_idx.saturating_add(local_idx);
                let sec = (frame_idx as f64) * fp / 1000.0;
                let scale_notes = cursor.notes_at(sec);
                apply_child_pitch_offset_to_midi(midi as f64, cfg, frame_idx, scale_notes) as f32
            })
            .collect()
    } else {
        timeline_midi_raw
    };

    Some(timeline_midi)
}

/// Cursor over scale segments for monotonic frame times (scale_segments ascending by time).
pub struct ScaleSegmentsCursor<'a> {
    segments: &'a [(f64, Vec<u8>)],
    index: usize,
}

impl<'a> ScaleSegmentsCursor<'a> {
    pub fn new(segments: &'a [(f64, Vec<u8>)]) -> Self {
        Self { segments, index: 0 }
    }

    pub fn notes_at(&mut self, sec: f64) -> &'a [u8] {
        while self.index + 1 < self.segments.len() && self.segments[self.index + 1].0 <= sec + 1e-9
        {
            self.index += 1;
        }
        self.segments
            .get(self.index)
            .map(|(_, notes)| notes.as_slice())
            .unwrap_or(&[])
    }
}

fn root_pitch_edit_state<'a>(
    timeline: &'a TimelineState,
    root_track_id: &str,
) -> Option<(&'a crate::state::Track, &'a crate::state::TrackParamsState)> {
    let track = timeline
        .tracks
        .iter()
        .find(|track| track.id == root_track_id)?;
    let entry = timeline.params_by_root_track.get(root_track_id)?;
    Some((track, entry))
}

fn clip_pitch_edit_state<'a>(
    timeline: &'a TimelineState,
    clip: &crate::state::Clip,
) -> Option<(&'a crate::state::Track, &'a crate::state::TrackParamsState)> {
    let clip_root = timeline.resolve_root_track_id(&clip.track_id)?;
    root_pitch_edit_state(timeline, &clip_root)
}

fn edit_midi_at_time_or_none(
    frame_period_ms: f64,
    pitch_edit: &[f32],
    abs_time_sec: f64,
) -> Option<f64> {
    if !(abs_time_sec.is_finite() && abs_time_sec >= 0.0) {
        return None;
    }

    let inv_fp = 1000.0 / frame_period_ms.max(0.1);
    let idx_f = abs_time_sec * inv_fp;
    if !(idx_f.is_finite() && idx_f >= 0.0) {
        return None;
    }
    let i0 = idx_f.floor() as isize;
    if i0 < 0 {
        return None;
    }
    let i0 = i0 as usize;
    if i0 >= pitch_edit.len() {
        return None;
    }
    let i1 = (i0 + 1).min(pitch_edit.len().saturating_sub(1));
    let frac = (idx_f - (i0 as f64)).clamp(0.0, 1.0);

    let e0 = pitch_edit.get(i0).copied().unwrap_or(0.0) as f64;
    let e1 = pitch_edit.get(i1).copied().unwrap_or(0.0) as f64;

    let e0 = if e0.is_finite() && e0 > 0.0 {
        Some(e0)
    } else {
        None
    };
    let e1 = if e1.is_finite() && e1 > 0.0 {
        Some(e1)
    } else {
        None
    };

    match (e0, e1) {
        (None, None) => None,
        (Some(v), None) => Some(v),
        (None, Some(v)) => Some(v),
        (Some(a), Some(b)) => {
            let v = a + (b - a) * frac;
            if v.is_finite() && v > 0.0 {
                Some(v)
            } else {
                None
            }
        }
    }
}

fn clip_midi_at_time(
    frame_period_ms: f64,
    clip_start_sec: f64,
    clip_midi: &[f32],
    abs_time_sec: f64,
) -> f64 {
    if !(abs_time_sec.is_finite() && abs_time_sec >= clip_start_sec) {
        return 0.0;
    }

    let local_sec = abs_time_sec - clip_start_sec;
    let inv_fp = 1000.0 / frame_period_ms.max(0.1);
    let idx_f = local_sec * inv_fp;
    if !(idx_f.is_finite() && idx_f >= 0.0) {
        return 0.0;
    }
    let i0 = idx_f.floor() as isize;
    if i0 < 0 {
        return 0.0;
    }
    let i0 = i0 as usize;
    if i0 >= clip_midi.len() {
        return 0.0;
    }
    let i1 = (i0 + 1).min(clip_midi.len().saturating_sub(1));
    let frac = (idx_f - (i0 as f64)).clamp(0.0, 1.0);

    let a = clip_midi.get(i0).copied().unwrap_or(0.0) as f64;
    let b = clip_midi.get(i1).copied().unwrap_or(0.0) as f64;

    let mut a = if a.is_finite() && a > 0.0 { a } else { 0.0 };
    let mut b = if b.is_finite() && b > 0.0 { b } else { 0.0 };
    if a <= 0.0 && b > 0.0 {
        a = b;
    }
    if b <= 0.0 && a > 0.0 {
        b = a;
    }
    if a <= 0.0 || b <= 0.0 {
        return 0.0;
    }

    let v = a + (b - a) * frac;
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn any_user_edit_in_range(
    frame_period_ms: f64,
    pitch_edit: &[f32],
    start_sec: f64,
    end_sec: f64,
) -> bool {
    let fp = frame_period_ms.max(0.1);
    let start_f = ((start_sec.max(0.0) * 1000.0) / fp).floor().max(0.0) as usize;
    let end_f = ((end_sec.max(start_sec) * 1000.0) / fp).ceil().max(0.0) as usize;
    let end_f = end_f.min(pitch_edit.len());
    if start_f >= end_f {
        return false;
    }

    // Short segments must be sampled densely, or tail edit points are missed (a short clip would
    // be judged "unedited").
    let span = end_f.saturating_sub(start_f);
    let stride = if span <= 256 {
        1
    } else {
        ((20.0 / fp).round() as usize).max(1) // about 20 ms for long regions
    };
    let mut i = start_f;
    let mut last_checked = start_f;
    while i < end_f {
        let v = pitch_edit.get(i).copied().unwrap_or(0.0);
        if v.is_finite() && v > 0.0 {
            return true;
        }
        last_checked = i;
        i += stride;
    }

    // Ensure tail frame is always checked even when stride skips it.
    let tail = end_f.saturating_sub(1);
    if tail != last_checked {
        let v = pitch_edit.get(tail).copied().unwrap_or(0.0);
        if v.is_finite() && v > 0.0 {
            return true;
        }
    }
    false
}

fn any_effective_pitch_change_in_range(
    frame_period_ms: f64,
    pitch_edit: &[f32],
    clip_start_sec: f64,
    clip_midi: &[f32],
    start_sec: f64,
    end_sec: f64,
) -> bool {
    let fp = frame_period_ms.max(0.1);
    let start_f = ((start_sec.max(0.0) * 1000.0) / fp).floor().max(0.0) as usize;
    let end_f = ((end_sec.max(start_sec) * 1000.0) / fp).ceil().max(0.0) as usize;
    let end_f = end_f.min(pitch_edit.len());
    if start_f >= end_f {
        return false;
    }

    // ~100ms sampling is enough to avoid wasting expensive inference.
    // Use a small epsilon to ignore tiny float noise in MIDI curves.
    let eps_semitones = 0.10f64;
    let span = end_f.saturating_sub(start_f);
    let stride = if span <= 256 {
        1
    } else {
        ((20.0 / fp).round() as usize).max(1)
    };

    let mut i = start_f;
    let mut last_checked = start_f;
    while i < end_f {
        let abs_time_sec = (i as f64) * fp / 1000.0;

        let orig = clip_midi_at_time(frame_period_ms, clip_start_sec, clip_midi, abs_time_sec);
        if !(orig.is_finite() && orig > 0.0) {
            i += stride;
            continue;
        }

        let Some(target) = edit_midi_at_time_or_none(frame_period_ms, pitch_edit, abs_time_sec)
        else {
            i += stride;
            continue;
        };

        if !(target.is_finite() && target > 0.0) {
            i += stride;
            continue;
        }

        if (target - orig).abs() > eps_semitones {
            return true;
        }

        last_checked = i;
        i += stride;
    }

    // Ensure tail frame is always checked even when stride skips it.
    let tail = end_f.saturating_sub(1);
    if tail != last_checked {
        let abs_time_sec = (tail as f64) * fp / 1000.0;
        let orig = clip_midi_at_time(frame_period_ms, clip_start_sec, clip_midi, abs_time_sec);
        if orig.is_finite() && orig > 0.0 {
            if let Some(target) =
                edit_midi_at_time_or_none(frame_period_ms, pitch_edit, abs_time_sec)
            {
                if target.is_finite() && target > 0.0 && (target - orig).abs() > eps_semitones {
                    return true;
                }
            }
        }
    }

    false
}

/// The truthful result of attempting to apply pitch processing to one clip.
///
/// A bare boolean cannot distinguish "this clip intentionally needs no pitch
/// processing" from "processing was required but the analysis/model was not
/// ready". Render paths treat the latter as a hard failure instead of keeping
/// the raw PCM and claiming success.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PitchEditApplication {
    /// The clip intentionally does not need pitch processing.
    NotNeeded,
    /// Pitch processing was applied (or satisfied by the render cache).
    Applied,
    /// Processing is required but its analysis input is not ready yet.
    Pending { reason: String },
    /// Processing is required but the configured backend/curve cannot run.
    Unavailable { reason: String },
}

impl PitchEditApplication {
    pub fn is_applied(&self) -> bool {
        matches!(self, Self::Applied)
    }
}

/// v2: Apply pitch edit to a single clip's stereo segment in-place.
///
/// Semantics:
/// - `pitch_edit[t] > 0`: target is absolute MIDI (user-set)
/// - `pitch_edit[t] == 0`: target is the clip's own original MIDI at that time (no change)
///
/// Returns whether processing was applied.
pub fn maybe_apply_pitch_edit_to_clip_segment(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
    clip_start_sec: f64,
    seg_start_sec: f64,
    sample_rate: u32,
    pcm_stereo: &mut Vec<f32>,
) -> Result<PitchEditApplication, String> {
    if pcm_stereo.len() < 2 {
        return Ok(PitchEditApplication::NotNeeded);
    }

    let Some((track, entry)) = clip_pitch_edit_state(timeline, clip) else {
        return Ok(PitchEditApplication::NotNeeded);
    };
    let child_offset_cfg = active_child_pitch_offset_config(timeline, &clip.track_id);
    let has_child_pitch_offset = child_offset_cfg.is_some();
    let child_formant_cfg = active_child_formant_offset_config(timeline, &clip.track_id);
    let has_child_formant_offset = child_formant_cfg.is_some();

    let algo = PitchEditAlgorithm::from_track_algo(&track.pitch_analysis_algo);
    if matches!(algo, PitchEditAlgorithm::Bypass) {
        return Ok(PitchEditApplication::NotNeeded);
    }

    // The three decisions share [`hifigan_effect_flags`] (Compose gate applied).
    let fx = hifigan_effect_flags(algo, track, entry, clip, clip_start_sec);
    let extra_processing = fx.breath;
    let tension_processing = fx.tension;
    let formant_processing = fx.formant;
    let growl_processing = fx.growl;
    /*
     * Diagnostic readout of the effect gates, logged only when the result changes: these four
     * booleans are what is needed to debug "breath / tension / growl has no effect" and "the
     * reference line does not update". Per-clip per-call logging (1152 lines on site) gets eaten
     * by the 8 MiB rotation; edge triggering keeps only the real flips.
     */
    crate::log_limiter::emit_on_change(
        log::Level::Debug,
        "pitch_edit.effect-flags",
        (
            extra_processing,
            tension_processing,
            formant_processing,
            growl_processing,
            track.compose_enabled,
        ),
        || {
            format!(
                "[pitch_edit] effects extra={extra_processing} tension={tension_processing} growl={growl_processing} formant={formant_processing} compose={}",
                track.compose_enabled
            )
        },
    );

    // When such effects are on and Mel Stretch is selected, the external pre-stretch must be
    // skipped so the processor does the internal time stretch with the real playback_rate.
    let processor_effect_processing = matches!(algo, PitchEditAlgorithm::NsfHifiganOnnx)
        && (extra_processing
            || tension_processing
            || formant_processing
            || growl_processing
            || has_child_formant_offset);

    // Compose off with no pitch reference block and no child formant offset: do not enter the
    // processor; the caller pre-stretches externally per [`processor_should_handle_stretch`].
    if !track.compose_enabled && !entry.has_pitch_adjustment_active && !processor_effect_processing
    {
        return Ok(PitchEditApplication::NotNeeded);
    }

    // A processor declaring handles_time_stretch with playback_rate != 1.0 must render for its
    // internal stretch even when the user edited no pitch/tension/formant.
    let needs_processor_stretch = {
        let kind = SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo);
        let compose_or_pitch_adjust = track.compose_enabled || entry.has_pitch_adjustment_active;
        let handles = crate::renderer::processor_handles_time_stretch(
            kind,
            compose_or_pitch_adjust || processor_effect_processing,
        );
        let rate = (clip.playback_rate as f64).max(1e-6);
        (handles && (rate - 1.0).abs() > 1e-6) || processor_effect_processing
    };

    // v2 semantics: do nothing until the user actually modified the edit curve.
    // This avoids treating auto-synced `pitch_edit` (e.g. copied from pitch_orig) as an edit.
    // Exception: needs_processor_stretch must enter the processor for its internal stretch.
    // Exception: with has_pitch_adjustment_active the MIDI pitch from the reference block is
    //   already in pitch_edit and rendering is needed even if pitch_edit_user_modified is false.
    if !entry.pitch_edit_user_modified
        && !entry.has_pitch_adjustment_active
        && !extra_processing
        && !tension_processing
        && !formant_processing
        && !has_child_pitch_offset
        && !has_child_formant_offset
        && !needs_processor_stretch
    {
        return Ok(PitchEditApplication::NotNeeded);
    }

    let frame_period_ms = entry.frame_period_ms.max(0.1);
    let pitch_edit = entry.pitch_edit.as_slice();

    // Processor capabilities decide seg_end_sec: with handles_time_stretch (e.g. vslib) input is
    // at source rate and output = source frames / playback_rate; otherwise PCM is pre-stretched.
    let kind = SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo);
    let clip_playback_rate = (clip.playback_rate as f64).max(1e-6);
    let processor_handles_stretch = crate::renderer::processor_handles_time_stretch(
        kind,
        track.compose_enabled || entry.has_pitch_adjustment_active || processor_effect_processing,
    );

    // Quick skip when user never set a target in this segment window.
    let seg_frames = pcm_stereo.len() / 2;
    // Output frame count (timeline frames): converted for internal stretch; with external
    // pre-stretch seg_frames already is the timeline frame count.
    let expected_out_frames = if processor_handles_stretch {
        ((seg_frames as f64) / clip_playback_rate).round().max(2.0) as usize
    } else {
        seg_frames
    };
    // seg_end_sec is always in timeline coordinates (output frames), keeping pitch edit range
    // detection consistent with the vocoder context.
    let seg_end_sec = seg_start_sec + (expected_out_frames as f64) / (sample_rate.max(1) as f64);
    let has_pitch_user_edit =
        any_user_edit_in_range(frame_period_ms, pitch_edit, seg_start_sec, seg_end_sec)
            || has_child_pitch_offset;
    if !has_pitch_user_edit
        && !extra_processing
        && !tension_processing
        && !formant_processing
        && !has_child_pitch_offset
        && !has_child_formant_offset
        && !needs_processor_stretch
    {
        return Ok(PitchEditApplication::NotNeeded);
    }

    // Backend unavailable (e.g. the ONNX session failed to load): the processor returns its input
    // unchanged although external stretching was skipped, so fall back to external stretching here.
    if !pitch_edit_backend_available_for_algo(algo) {
        if processor_handles_stretch && (clip_playback_rate - 1.0).abs() > 1e-6 {
            *pcm_stereo = crate::time_stretch::time_stretch_interleaved(
                pcm_stereo,
                2,
                sample_rate,
                expected_out_frames,
                crate::time_stretch::resolved_external_stretch_algorithm(),
            );
        }
        let needs_processing = has_pitch_user_edit
            || extra_processing
            || tension_processing
            || formant_processing
            || growl_processing
            || has_child_pitch_offset
            || has_child_formant_offset;
        if needs_processing {
            return Ok(PitchEditApplication::Unavailable {
                reason: "pitch_backend_unavailable".to_string(),
            });
        }
        return Ok(PitchEditApplication::NotNeeded);
    }

    log::trace!(
        "[pitch_edit] clip_id={} algo={:?} seg=[{:.3},{:.3}) compose_enabled={} user_modified={}",
        clip.id,
        algo,
        seg_start_sec,
        seg_end_sec,
        track.compose_enabled,
        entry.pitch_edit_user_modified
    );

    // vslib uses its own analysis and absolute target pitch (VslibSetPitchArray), so the original
    // MIDI curve is not needed: any_user_edit_in_range alone triggers synthesis.
    #[cfg(feature = "vslib")]
    let is_vslib = matches!(algo, PitchEditAlgorithm::VocalShifterVslib);
    #[cfg(not(feature = "vslib"))]
    let is_vslib = false;

    // Build the clip input pitch curve (root curve + child-track offsets); pure effect/stretch
    // processing does not need the analysis curve.
    let pitch_edit_pending = has_pitch_user_edit || entry.has_pitch_adjustment_active;
    let timeline_midi: Vec<f32> = match build_clip_input_pitch_curve(
        timeline,
        clip,
        clip_start_sec,
        frame_period_ms,
        clip_playback_rate,
        is_vslib,
    ) {
        Some(v) => v,
        None => {
            // The curve is not ready (analysis unfinished/unavailable): no pitch synthesis.
            if pitch_edit_pending {
                // Fall back to external stretching (it was skipped) so the audio length is right;
                // ClipPitchReady re-renders once analysis completes.
                if processor_handles_stretch && (clip_playback_rate - 1.0).abs() > 1e-6 {
                    *pcm_stereo = crate::time_stretch::time_stretch_interleaved(
                        pcm_stereo,
                        2,
                        sample_rate,
                        expected_out_frames,
                        crate::time_stretch::resolved_external_stretch_algorithm(),
                    );
                }
                return Ok(PitchEditApplication::Pending {
                    reason: "pitch_analysis_pending".to_string(),
                });
            }
            // Pure effect/stretch processing: pass an empty curve; the processor falls back to an
            // external time-stretch algorithm.
            Vec::new()
        }
    };

    if has_pitch_user_edit && !has_child_pitch_offset && !is_vslib {
        // Skip when the edited pitch equals the original and no other effect needs processing.
        let has_effective_pitch_change = any_effective_pitch_change_in_range(
            frame_period_ms,
            pitch_edit,
            clip_start_sec,
            &timeline_midi,
            seg_start_sec,
            seg_end_sec,
        );
        if !has_effective_pitch_change
            && !(extra_processing
                || tension_processing
                || formant_processing
                || needs_processor_stretch)
        {
            return Ok(PitchEditApplication::NotNeeded);
        }
    }

    let mut effective_pitch_edit: Vec<f32> = pitch_edit.to_vec();
    if let Some(ref cfg) = child_offset_cfg {
        // Tempo Map aware: resolve the effective scale per frame time (monotonic, uses a cursor).
        let scale_segments = timeline.scale_segments();
        let mut cursor = ScaleSegmentsCursor::new(&scale_segments);
        for (frame_idx, value) in effective_pitch_edit.iter_mut().enumerate() {
            if *value > 0.0 {
                let sec = (frame_idx as f64) * frame_period_ms / 1000.0;
                let scale_notes = cursor.notes_at(sec);
                *value =
                    apply_child_pitch_offset_to_midi(*value as f64, cfg, frame_idx, scale_notes)
                        as f32;
            }
        }

        if is_vslib && !timeline_midi.is_empty() {
            let fp = frame_period_ms.max(0.1);
            let start_idx = crate::frame_grid::frame_at_time(clip_start_sec, fp);
            for (local_idx, midi) in timeline_midi.iter().copied().enumerate() {
                if !(midi.is_finite() && midi > 0.0) {
                    continue;
                }
                let abs_idx = start_idx.saturating_add(local_idx);
                if abs_idx >= effective_pitch_edit.len() {
                    break;
                }
                if effective_pitch_edit[abs_idx] <= 0.0 {
                    effective_pitch_edit[abs_idx] = midi;
                }
            }
        }
    }
    let pitch_edit_for_ctx = effective_pitch_edit.as_slice();

    // -- Channel fan-out --
    // The chain is mono: true stereo runs L and R through it and interleaves; an effectively mono
    // source (or unknown source_channels) is processed once and copied.
    // Serial on purpose, do not use rayon: the ONNX sessions are shared `Mutex`es and WORLD's
    // reentrancy is unverified (silent corruption). See the design notes page.
    let frames = seg_frames;
    // kind / clip_playback_rate / processor_handles_stretch / expected_out_frames are computed
    // above the function.
    let source_channels = clip.source_channels.unwrap_or(1).max(1) as usize;
    let fanout_channels =
        crate::channel_mode::effective_channels(source_channels as u16, clip.take_channel_mode())
            as usize;

    let processed_channels: Option<Vec<Vec<f32>>> =
        MONO_SCRATCH.with(|buf| -> Result<Option<Vec<Vec<f32>>>, String> {
            let mut mono = buf.borrow_mut();

            // Called through the ClipProcessor trait (decouples the synthesis chain).
            let processor = crate::renderer::get_processor(kind);
            if !processor.is_available() {
                return Ok(None);
            }

            // Read vocoder-specific curves/parameters from TrackParamsState (Phase 5 fields).
            let extra_curves = &entry.extra_curves;
            let extra_params = &entry.extra_params;

            // A clip-level override wins; otherwise fall back to the track level.
            let extra_curves: &std::collections::HashMap<String, Vec<f32>> =
                clip.extra_curves.as_ref().unwrap_or(extra_curves);
            let extra_params: &std::collections::HashMap<String, f64> =
                clip.extra_params.as_ref().unwrap_or(extra_params);

            // Child-track formant offset: inject the effective curve accumulated along the parent
            // hierarchy into the processor. The HashMap is cloned only when a child offset exists.
            let child_formant_curve = if has_child_formant_offset {
                build_clip_effective_formant_shift_curve(
                    timeline,
                    clip,
                    entry,
                    entry.pitch_edit.len().max(1),
                )
            } else {
                None
            };
            let effective_extra_curves_storage;
            let extra_curves_for_ctx: &std::collections::HashMap<String, Vec<f32>> =
                if let Some(curve) = child_formant_curve {
                    effective_extra_curves_storage = {
                        let mut cloned = extra_curves.clone();
                        cloned.insert("formant_shift_cents".to_string(), curve);
                        cloned
                    };
                    &effective_extra_curves_storage
                } else {
                    extra_curves
                };

            // Strip gated curves when a switch is off: consumers read the curves without looking
            // at the switch, so they must not be delivered. `ClipProcessContext` is built only
            // here (see `gate_hifigan_effect_curves`).
            let gated_curves =
                gate_hifigan_effect_curves(extra_curves_for_ctx, extra_params, track.compose_enabled);
            let extra_curves_for_ctx: &std::collections::HashMap<String, Vec<f32>> = &gated_curves;

            // If the processor handles time stretching itself (e.g. vslib Timing control points),
            // pass the real playback_rate; otherwise the PCM is pre-stretched and rate=1.0.
            let ctx_playback_rate = if processor_handles_stretch { clip_playback_rate } else { 1.0 };

            let mut outs: Vec<Vec<f32>> = Vec::with_capacity(fanout_channels);
            for channel in 0..fanout_channels {
                mono.clear();
                mono.reserve(frames); // preallocate
                // Strided read of the target channel plane, avoiding memset and bounds checks.
                if channel == 0 {
                    mono.extend(pcm_stereo.iter().step_by(2).take(frames).copied());
                } else {
                    mono.extend(pcm_stereo.iter().skip(1).step_by(2).take(frames).copied());
                }

                let ctx = crate::renderer::ClipProcessContext {
                    mono_pcm: mono.as_slice(),
                    channel_index: channel as u16,
                    source_fingerprint: clip.source_file_fingerprint,
                    sample_rate,
                    clip_start_sec,
                    seg_start_sec,
                    seg_end_sec: seg_start_sec
                        + (expected_out_frames as f64) / (sample_rate.max(1) as f64),
                    frame_period_ms,
                    pitch_edit: pitch_edit_for_ctx,
                    clip_midi: &timeline_midi,
                    playback_rate: ctx_playback_rate,
                    out_frames: expected_out_frames,
                    clip_id: &clip.id,
                    extra_curves: extra_curves_for_ctx,
                    extra_params,
                };
                if is_vslib && channel == 0 {
                    debug_eprintln!(
                        "[pitch_edit:vslib] dispatch clip_id={} processor={} available={} handles_stretch={} in_frames={} out_frames={} channels={} seg=[{:.3},{:.3}) rate={:.3}",
                        clip.id,
                        processor.id(),
                        processor.is_available(),
                        processor_handles_stretch,
                        mono.len(),
                        expected_out_frames,
                        fanout_channels,
                        seg_start_sec,
                        ctx.seg_end_sec,
                        ctx.playback_rate,
                    );
                }
                // Declare which of the clip's N parallel units this channel is (progress folding
                // is in `renderer::progress`), before process().
                let _unit = crate::renderer::progress::ClipUnitGuard::enter(channel, fanout_channels);
                let out = processor.process(&ctx)?;
                if is_vslib && channel == 0 {
                    let nonzero = out.iter().filter(|&&v| v.abs() > 1e-6).count();
                    let peak = out.iter().fold(0.0f32, |acc, &v| acc.max(v.abs()));
                    debug_eprintln!(
                        "[pitch_edit:vslib] result clip_id={} out_frames={} nonzero={} peak={:.6}",
                        clip.id,
                        out.len(),
                        nonzero,
                        peak,
                    );
                }
                outs.push(out);
            }
            Ok(Some(outs))
        })?;

    let Some(processed_channels) = processed_channels else {
        return Ok(PitchEditApplication::Unavailable {
            reason: "processor_unavailable".to_string(),
        });
    };

    // If the output size differs from the input, resize the Vec and write (per-channel frame count
    // is min'd to guard against inconsistent processor output; normally both are
    // expected_out_frames).
    let actual_frames = processed_channels
        .iter()
        .map(|c| c.len())
        .min()
        .unwrap_or(0);
    if processed_channels
        .iter()
        .any(|c| c.len() != expected_out_frames)
    {
        log_warn_limited!(
            "pitch_edit: output length mismatch (got {:?}, expected {}), adjusting",
            processed_channels
                .iter()
                .map(|c| c.len())
                .collect::<Vec<_>>(),
            expected_out_frames
        );
    }

    let stereo_out = actual_frames * 2;
    pcm_stereo.clear();
    pcm_stereo.reserve(stereo_out);
    if processed_channels.len() <= 1 {
        // Effectively mono: copy to both channels (no index bounds checks, bulk write).
        if let Some(processed) = processed_channels.first() {
            for &v in processed.iter().take(actual_frames) {
                pcm_stereo.push(v);
                pcm_stereo.push(v);
            }
        }
    } else {
        // True stereo: interleave L/R.
        let l = &processed_channels[0];
        let r = &processed_channels[1];
        for f in 0..actual_frames {
            pcm_stereo.push(l[f]);
            pcm_stereo.push(r[f]);
        }
    }
    // Pad or trim to expected length if needed
    while pcm_stereo.len() < expected_out_frames * 2 {
        pcm_stereo.push(0.0);
        pcm_stereo.push(0.0);
    }
    if pcm_stereo.len() > expected_out_frames * 2 {
        pcm_stereo.truncate(expected_out_frames * 2);
    }

    // Sanitize before writing out (seam.rs contract): non-finite to 0, clamp to [-1, 1], as the
    // realtime mix path does; a NaN would reach the caches and export.
    crate::seam::sanitize_finite_in_place(pcm_stereo);

    Ok(PitchEditApplication::Applied)
}

pub fn is_pitch_edit_active(timeline: &TimelineState) -> bool {
    let selected = timeline
        .selected_track_id
        .clone()
        .or_else(|| timeline.tracks.first().map(|t| t.id.clone()))
        .unwrap_or_default();
    let Some(root) = timeline.resolve_root_track_id(&selected) else {
        return false;
    };

    let track = timeline.tracks.iter().find(|t| t.id == root);
    let Some(track) = track else {
        return false;
    };
    if !track.compose_enabled {
        return false;
    }

    let algo = PitchEditAlgorithm::from_track_algo(&track.pitch_analysis_algo);
    if matches!(algo, PitchEditAlgorithm::Bypass) {
        return false;
    }

    let entry = timeline.params_by_root_track.get(&root);
    let Some(entry) = entry else {
        return false;
    };

    // v2 semantics: pitch edit is considered active only after the user modifies the edit curve.
    entry.pitch_edit_user_modified
}

pub fn is_pitch_edit_backend_available(timeline: &TimelineState) -> bool {
    let selected = timeline
        .selected_track_id
        .clone()
        .or_else(|| timeline.tracks.first().map(|t| t.id.clone()))
        .unwrap_or_default();
    let Some(root) = timeline.resolve_root_track_id(&selected) else {
        return false;
    };

    let track = timeline.tracks.iter().find(|t| t.id == root);
    let Some(track) = track else {
        return false;
    };

    pitch_edit_backend_available_for_track(track)
}

pub fn semitone_to_ratio(semitones: f64) -> f64 {
    semitone_ratio(semitones)
}

/// Whether the clip needs pitch edit processing.
pub fn does_clip_need_pitch_edit(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
    clip_start_sec: f64,
) -> bool {
    does_clip_need_processor_render(timeline, clip, clip_start_sec)
}

pub fn does_clip_need_processor_render(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
    clip_start_sec: f64,
) -> bool {
    let has_child_pitch_offset =
        active_child_pitch_offset_config(timeline, &clip.track_id).is_some();
    let has_child_formant_offset =
        active_child_formant_offset_config(timeline, &clip.track_id).is_some();
    let Some(clip_root) = timeline.resolve_root_track_id(&clip.track_id) else {
        return false;
    };

    let Some((track, entry)) = root_pitch_edit_state(timeline, &clip_root) else {
        return false;
    };

    let algo = PitchEditAlgorithm::from_track_algo(&track.pitch_analysis_algo);
    if matches!(algo, PitchEditAlgorithm::Bypass) {
        return false;
    }

    // Same source as [`processor_should_handle_stretch`] / `should_process_segment`, with the
    // Compose gate applied (see [`hifigan_effect_flags`]).
    let fx = hifigan_effect_flags(algo, track, entry, clip, clip_start_sec);
    let effect_processing = matches!(algo, PitchEditAlgorithm::NsfHifiganOnnx)
        && (fx.any() || has_child_formant_offset);

    // With an unmuted pitch reference block, pre-render even when compose_enabled is false so its
    // MIDI data reaches the audio blocks of the same group; likewise for hand-drawn pitch curves.
    if !track.compose_enabled
        && !entry.has_pitch_adjustment_active
        && !entry.pitch_edit_user_modified
        && !effect_processing
    {
        return false;
    }
    // Backend unavailable and no pitch edit: no pre-render, except effect processing, which falls
    // back to external stretching in maybe_apply.
    if !pitch_edit_backend_available_for_track(track)
        && !entry.pitch_edit_user_modified
        && !effect_processing
    {
        return false;
    }

    // A processor declaring handles_time_stretch with playback_rate != 1.0 pre-renders for its
    // internal stretch even without a pitch edit.
    let needs_processor_stretch = {
        let kind = crate::state::SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo);
        let compose_or_pitch_adjust = track.compose_enabled || entry.has_pitch_adjustment_active;
        let handles =
            crate::renderer::processor_handles_time_stretch(kind, compose_or_pitch_adjust);
        let rate = (clip.playback_rate as f64).max(1e-6);
        handles && (rate - 1.0).abs() > 1e-6
    };

    // v2 semantics: only treat pitch edit as active after the user modified the edit curve.
    // Otherwise `pitch_edit` may be auto-synced to `pitch_orig` and contain non-zero MIDI values,
    // which should NOT trigger synthesis / prerender.
    // Exception: needs_processor_stretch must pre-render for the internal stretch.
    // Exception: with has_pitch_adjustment_active the MIDI pitch from the reference block is
    //   already in pitch_edit and rendering is needed even if pitch_edit_user_modified is false.
    if !entry.pitch_edit_user_modified
        && !entry.has_pitch_adjustment_active
        && !fx.breath
        && !fx.tension
        && !fx.formant
        && !fx.growl
        && !has_child_pitch_offset
        && !has_child_formant_offset
        && !needs_processor_stretch
    {
        return false;
    }

    if fx.breath
        || fx.tension
        || fx.formant
        || fx.growl
        || has_child_pitch_offset
        || has_child_formant_offset
        || needs_processor_stretch
    {
        return true;
    }

    let frame_period_ms = entry.frame_period_ms.max(0.1);
    let pitch_edit = entry.pitch_edit.as_slice();

    // Check for a user pitch edit inside the clip range, using the visible timeline length
    // (length_sec), not the source duration (it grows at playback_rate < 1).
    let clip_end_sec = clip_start_sec + clip.length_sec.max(0.0);
    any_user_edit_in_range(frame_period_ms, pitch_edit, clip_start_sec, clip_end_sec)
}
