//! Command payloads and option types for `TimelineState` clip/track operations.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use super::*;
use crate::midi_import::MidiNoteEvent;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MoveClipPayload {
    pub clip_id: String,
    pub start_sec: f64,
    #[serde(default)]
    pub track_id: Option<String>,
    /// Auto-crossfade target, committed in the **same command** as the geometry (one
    /// checkpoint; a separate second command relied on an implicit snapshot timing).
    #[serde(default)]
    pub auto_fade_in_sec: Option<f64>,
    #[serde(default)]
    pub auto_fade_out_sec: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkClipStatePatch {
    pub clip_id: String,
    #[serde(flatten)]
    pub patch: ClipStatePatch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DuplicateClipsTrackMode {
    SameTrack,
    OffsetTracks { offset: i32 },
    ExplicitMapping { mapping: HashMap<String, String> },
    NewTracks,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateClipsBulkPayload {
    pub source_clip_ids: Vec<String>,
    pub delta_sec: f64,
    pub track_mode: DuplicateClipsTrackMode,
    #[serde(default)]
    pub copy_linked_params: bool,
    #[serde(default)]
    pub select_created_clips: bool,
    #[serde(default)]
    pub apply_auto_crossfade: bool,
    #[serde(default)]
    pub place_on_selected_track: bool,
    pub rename_copies: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateClipTemplatePayload {
    pub track_id: String,
    pub name: String,
    pub start_sec: f64,
    pub length_sec: f64,
    #[serde(default)]
    pub source_clip_id: Option<String>,
    pub source_path: Option<String>,
    pub gain: Option<f32>,
    /// Item-layer gain (timeline knob / REAPER item D_VOL); legacy `gain` is the take layer.
    #[serde(default)]
    pub clip_gain: Option<f32>,
    pub muted: Option<bool>,
    pub source_start_sec: Option<f64>,
    pub source_end_sec: Option<f64>,
    pub playback_rate: Option<f32>,
    pub reversed: Option<bool>,
    #[serde(default)]
    pub loop_enabled: Option<bool>,
    #[serde(default)]
    pub snap_offset_sec: Option<f64>,
    pub fade_in_sec: Option<f64>,
    pub fade_out_sec: Option<f64>,
    pub fade_in_shape: Option<f64>,
    pub fade_out_shape: Option<f64>,
    pub fade_in_dir: Option<f64>,
    pub fade_out_dir: Option<f64>,
    #[serde(default)]
    pub auto_fade_in_sec: Option<f64>,
    #[serde(default)]
    pub auto_fade_out_sec: Option<f64>,
    pub linked_params: Option<LinkedParamCurvesPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_note_data: Option<Vec<MidiNoteEvent>>,
    #[serde(default)]
    pub midi_fill_gaps: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateClipsBulkPayload {
    pub templates: Vec<CreateClipTemplatePayload>,
    #[serde(default)]
    pub select_created_clips: bool,
}

/// One request of a bulk track creation (input of `add_track_tree`).
///
/// The parent is an index, not an id (new ids are unknown beforehand), so one call describes
/// the whole tree. Cost: **a parent must precede its children** (DFS pre-order).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackTreeNode {
    pub name: String,
    /// Index of the parent **within this call**; `None` = root track.
    #[serde(default)]
    pub parent_index: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClipStatePatch {
    pub name: Option<String>,
    pub start_sec: Option<f64>,
    pub length_sec: Option<f64>,
    /// **Take-level** gain (take properties panel; REAPER take `D_VOL`). The name carries
    /// `take` because the bare `gain` key was once used for the item layer (see
    /// `gain_layer_tests`). `alias = "gain"` only keeps old frontends/projects readable; new
    /// code always sends `takeGain`.
    #[serde(default, alias = "gain")]
    pub take_gain: Option<f32>,
    /// **Item-level gain** (timeline knob; REAPER `D_VOL`). Kept apart from `take_gain`: they
    /// are two knobs in REAPER and one merged number cannot be split again.
    pub item_gain: Option<f32>,
    pub muted: Option<bool>,
    pub source_start_sec: Option<f64>,
    pub source_end_sec: Option<f64>,
    pub playback_rate: Option<f32>,
    /// Clip-level playback multiplier; modifier-key stretch edits this layer, not the take rate.
    pub clip_playback_rate: Option<f32>,
    pub reversed: Option<bool>,
    #[serde(default)]
    pub loop_enabled: Option<bool>,
    pub snap_offset_sec: Option<f64>,
    pub fade_in_sec: Option<f64>,
    pub fade_out_sec: Option<f64>,
    pub fade_in_shape: Option<f64>,
    pub fade_out_shape: Option<f64>,
    /// Fade curvature. **Which host field it lands in depends on the host version**: REAPER
    /// <= 7.80 writes `D_FADEINDIR`, >= 7.81 `D_FADEINDIR_NEW` (ranges in the official header
    /// `sdk/reaper_plugin_functions.h`). The standalone app uses its own curvature axis.
    pub fade_in_dir: Option<f64>,
    pub fade_out_dir: Option<f64>,
    /// Fade S parameter, meaningful only for REAPER >= 7.81 (`D_FADEINDIR2_NEW`); old hosts
    /// and the standalone app have no such concept, so a write is **explicitly rejected**, not
    /// silently dropped.
    #[serde(default)]
    pub fade_in_s: Option<f64>,
    #[serde(default)]
    pub fade_out_s: Option<f64>,
    pub auto_fade_in_sec: Option<f64>,
    pub auto_fade_out_sec: Option<f64>,
    pub color: Option<String>,
    pub formant_morph: Option<ClipFormantMorph>,
    /// Channel mode (0..=4 as REAPER CHANMODE; see [`crate::channel_mode`]). A **content-
    /// level** property like gain / reversed / loop_enabled, so it takes part in "sync edit all
    /// takes" ([`ClipPolicy::sync_edits_across_takes`](super::ClipPolicy)).
    #[serde(default)]
    pub channel_mode: Option<i32>,
    /// REAPER item I_GROUPID adapted by the plugin host; the standalone app never fills it.
    #[serde(default, rename = "hostGroupId")]
    pub host_group_id: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitTransitionMode {
    FadeOnly,
    ExtendOverlap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitTransitionDurationUnit {
    Seconds,
    Percent,
}

/// Split-transition options, parsed from global UI settings (`split_clip_with_transition`).
#[derive(Debug, Clone)]
pub struct SplitTransitionOptions {
    pub enabled: bool,
    pub mode: SplitTransitionMode,
    pub duration_unit: SplitTransitionDurationUnit,
    pub duration_sec: f64,
    pub duration_percent: f64,
    pub curve: Option<String>,
    /// In extend-overlap mode, whether to also fade in/out the overlap region.
    pub overlap_fades: bool,
}

/// Ripple editing mode (REAPER Ripple Editing).
///
/// - `Off`: edits affect only the edited object (default, as REAPER).
/// - `Track`: later clips on the edited clip's track shift too (REAPER "per selected track").
/// - `All`: later clips on all tracks shift, keeping multi-track alignment (REAPER "all tracks").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RippleMode {
    Off,
    Track,
    All,
}

impl RippleMode {
    /// Parses a persisted string; unknown values fall back to `Off`. Not named `from_str`
    /// (clashes with `FromStr::from_str`, `clippy::should_implement_trait`): it returns `Self`,
    /// and "parse failure" deliberately means falling back to `Off`.
    pub fn from_persisted(value: &str) -> Self {
        match value {
            "track" => Self::Track,
            "all" => Self::All,
            _ => Self::Off,
        }
    }
}

/// Action mode of silence removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilenceRemovalAction {
    /// Delete silent parts and close the gaps.
    Close,
    /// Delete silent parts, keep the gaps.
    Keep,
    /// Only cut at silence boundaries.
    Split,
}

/// Result of [`TimelineState::apply_silence_removal`].
#[derive(Debug, Default)]
pub struct SilenceRemovalOutcome {
    /// Audible clips still present (the frontend restores the selection from them).
    pub kept_clip_ids: Vec<String>,
    pub removed_clip_ids: Vec<String>,
    /// Root tracks whose geometry changed (to schedule pitch reanalysis).
    pub touched_root_track_ids: std::collections::HashSet<String>,
}

/// Take metadata snapshot needed for the check (cloned under the lock, disk IO outside it).
/// Lives in model (not app) because its consumers are `TimelineState::source_file_check_list`
/// and the comparison logic, a capability of the model itself.
pub struct SourceFileCheckItem {
    pub clip_id: String,
    pub clip_name: String,
    pub source_path: String,
    pub source_file_mtime: Option<u64>,
    pub source_file_size: Option<u64>,
    pub source_file_fingerprint: Option<u64>,
}
