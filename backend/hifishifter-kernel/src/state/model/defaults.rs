//! Serde default / skip helpers and small default-value constructors.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/model.md

use super::*;
use std::collections::{BTreeMap, HashSet};

pub(in crate::state) fn default_frame_period_ms() -> f64 {
    5.0
}

pub(super) fn default_project_scale_notes() -> Vec<u8> {
    vec![0, 2, 4, 5, 7, 9, 11]
}

pub(super) fn default_formant_target_f1_hz() -> f64 {
    800.0
}

pub(super) fn default_formant_target_f2_hz() -> f64 {
    1400.0
}

pub(super) fn default_formant_strength() -> f64 {
    0.50
}

pub(super) fn default_gain() -> f32 {
    1.0
}

pub(super) fn default_playback_rate() -> f32 {
    1.0
}

pub(super) fn is_false(value: &bool) -> bool {
    !*value
}

pub(super) fn is_default_frame_period(value: &f64) -> bool {
    *value == default_frame_period_ms()
}

pub(super) fn btree_map_string_track_params_is_empty(
    value: &BTreeMap<String, TrackParamsState>,
) -> bool {
    value.is_empty()
}

pub(super) fn hash_set_string_is_empty(value: &HashSet<String>) -> bool {
    value.is_empty()
}

/// Deserialization default (older project files lack the field): the next
/// track order starts at 1, matching `TimelineState::default()`.
pub(super) fn default_next_track_order() -> i32 {
    1
}

/// Deserialization default for `fade_in_curve`/`fade_out_curve`.
///
/// Must be the empty string: `reconcile_legacy_fade_fields` treats an empty
/// curve string as "not set" (see [`Clip::reconcile_legacy_fade_fields`]).
/// If old projects lacking the field defaulted to a named curve such as
/// "sine", the legacy migration would wrongly overwrite the new shape/dir
/// model (e.g. 1.1 → 5.0 on load). Real legacy data carries non-empty curve
/// strings in the file, and engine/import construction sites
/// (audio_engine, pitch_editing, ...) write literal strings, never going
/// through this default.
pub(super) fn default_fade_curve() -> String {
    String::new()
}

const TRACK_COLOR_PALETTE: &[&str] = &[
    "#74787e", // gray (initial Main track color; start of the rotation)
    "#4a8fd1", // blue
    "#7b6bc4", // purple
    "#43a875", // green
    "#cf6f2e", // orange
    "#f087b5", // pink
    "#b845a5", // magenta
    "#f0d25e", // yellow
    "#d94f4a", // red
];

pub(in crate::state) fn track_palette_color(index: usize) -> String {
    TRACK_COLOR_PALETTE[index % TRACK_COLOR_PALETTE.len()].to_string()
}

pub(in crate::state) fn default_clip_color() -> String {
    "emerald".to_string()
}
