//! Per-track parameter state and clip-level parameter payload types.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrackParamsState {
    #[serde(
        default = "default_frame_period_ms",
        skip_serializing_if = "is_default_frame_period"
    )]
    pub frame_period_ms: f64,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_orig: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_edit: Vec<f32>,

    #[serde(default, skip_serializing_if = "is_false")]
    pub pitch_edit_user_modified: bool,

    /// Whether an active pitch-reference block (non-muted MIDI clip) is in this track group.
    #[serde(skip)]
    pub has_pitch_adjustment_active: bool,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tension_orig: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tension_edit: Vec<f32>,

    #[serde(skip)]
    pub pitch_orig_key: Option<String>,
    /// Root layout key: only answers "which project windows hold these content slices". A
    /// layout change triggers **reassembly**, not reanalysis (the cache is keyed by content).
    #[serde(skip)]
    pub pitch_layout_key: Option<String>,

    /// Projection fingerprint (`pitch_analysis::projection_fingerprint`) when `pitch_orig_key`
    /// was written; separates a projection fork from a real geometry change. See docs.
    #[serde(skip)]
    pub pitch_projection_fingerprint: Option<u64>,

    /// Start of the original line's bounded "waiting for reassembly" (monotonic ms, `None` =
    /// not waiting). See docs.
    #[serde(skip)]
    pub pitch_orig_pending_since_ms: Option<u64>,

    /// Pending Reaper-import pitch offset (semitones): `pitch_edit = pitch_orig + offset`
    /// once analysis completes.
    #[serde(skip)]
    pub pending_pitch_offset: Option<Vec<f32>>,

    /// Automation curves (key = `ParamDescriptor::id`); `volume` / `pan` / `dyn` are common and
    /// kept across algorithm switches. A missing key means the parameter default.
    #[serde(
        default,
        with = "sorted_curve_map",
        skip_serializing_if = "HashMap::is_empty"
    )]
    pub extra_curves: HashMap<String, Vec<f32>>,

    /// Original level baseline (DYN's `*DYN`): per-frame **absolute multiplier** (1.0 = 0 dBFS).
    /// Derived, not persisted, invalidated via `dyn_orig_key`; never normalize it.
    #[serde(skip)]
    pub dyn_orig: Vec<f32>,

    /// Cache-validity key of the baseline (`build_root_dyn_key`, written only on a full hit).
    #[serde(skip)]
    pub dyn_orig_key: Option<String>,

    /// Key of the geometry `dyn_orig` **actually derives from** (written on every assembly).
    #[serde(skip)]
    pub dyn_orig_source_key: Option<String>,

    /// The last assembly hit the cache for only **some** clips (the curve was not updated).
    #[serde(skip)]
    pub pitch_assembly_partial: bool,

    /// Vocoder static params (key = `ParamDescriptor::id`, enum integers as f64): **track
    /// settings**, not curve views. Display composition must carry them over verbatim.
    #[serde(
        default,
        with = "sorted_f64_map",
        skip_serializing_if = "HashMap::is_empty"
    )]
    pub extra_params: HashMap<String, f64>,

    /// Static-param keys the client **explicitly deleted** (empty on normal commits).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub extra_params_removed: BTreeSet<String>,

    /// The sole user-edit authority of param blocks: declarative source-domain blocks (no
    /// absolute frames); the display range is derived by `param_blocks::compose`.
    #[serde(
        default,
        skip_serializing_if = "crate::param_blocks::ParamBlockEditSet::is_empty"
    )]
    pub param_block_edits: crate::param_blocks::ParamBlockEditSet,
    /// Derived view of the latest composition. **Not persisted**: rebuilt from the edit set.
    #[serde(skip)]
    pub param_block_view: Option<crate::param_blocks::ParamBlockView>,
}

impl TrackParamsState {
    /// True when no user data needs persisting on project save: all-zero/empty pitch, tension
    /// and automation curves deserialize to the default state, so the whole root-track record
    /// can be omitted.
    pub fn is_empty_project_data(&self) -> bool {
        self.pitch_orig.is_empty()
            && self.pitch_edit.is_empty()
            && !self.pitch_edit_user_modified
            && self.tension_orig.is_empty()
            && self.tension_edit.is_empty()
            && self.extra_curves.is_empty()
            && self.extra_params.is_empty()
            && self.param_block_edits.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LinkedParamCurvesPayload {
    #[serde(
        default = "default_frame_period_ms",
        skip_serializing_if = "is_default_frame_period"
    )]
    pub frame_period_ms: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_edit: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tension_edit: Vec<f32>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub extra_curves: HashMap<String, Vec<f32>>,
}

/// Geometry (seconds) of one clip before/after a stretch, for "locked param curves" mapping.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StretchLinkedRangeSec {
    pub old_start_sec: f64,
    pub old_length_sec: f64,
    pub new_start_sec: f64,
    pub new_length_sec: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClipFormantMorph {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_formant_target_f1_hz")]
    pub target_f1_hz: f64,
    #[serde(default = "default_formant_target_f2_hz")]
    pub target_f2_hz: f64,
    #[serde(default = "default_formant_strength")]
    pub strength: f64,
}

impl Default for ClipFormantMorph {
    fn default() -> Self {
        Self {
            enabled: false,
            target_f1_hz: default_formant_target_f1_hz(),
            target_f2_hz: default_formant_target_f2_hz(),
            strength: default_formant_strength(),
        }
    }
}
