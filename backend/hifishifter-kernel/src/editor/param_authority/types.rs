//! Authority run data types, parameter keys and the default/edited tables.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PITCH_EDIT: &str = "pitch_edit";
pub const TENSION_EDIT: &str = "tension_edit";
pub const EXTRA_DYN: &str = "extra:dyn";
pub const EXTRA_VOLUME: &str = "extra:volume";
pub const EXTRA_BREATH_GAIN: &str = "extra:breath_gain";

/// The default parameter-frame grid period shared by every curve surface.
pub const DEFAULT_FRAME_PERIOD_MS: f64 = 5.0;
pub(super) const MAX_RUN_VALUES: usize = 1_000_000;
pub(super) const MAX_RUNS_PER_PARAM: usize = 65_536;

/// Quantization tolerance for time comparisons (seconds); see the design notes.
pub(super) const EPS: f64 = 1e-9;

/// Quantization tolerance in frame-position space (cells); see the design notes.
const POS_EPS: f64 = 1e-9;

/// Whether `sec` lies inside the half-open window `[start, end)`. The single criterion for
/// "is there an edit here" (see the design notes).
pub(crate) fn window_covers(sec: f64, start: f64, end: f64) -> bool {
    sec.is_finite() && end > start && sec >= start - EPS && sec < end - EPS
}

fn default_frame_period_ms() -> f64 {
    DEFAULT_FRAME_PERIOD_MS
}

/// Default value of a parameter key ("unedited" semantics). The single default table, so write
/// paths, validation and display cannot each interpret "what counts as an edit".
pub fn default_value_for_key(key: &str) -> f32 {
    match key {
        PITCH_EDIT | TENSION_EDIT => 0.0,
        EXTRA_DYN => -1.0,
        EXTRA_VOLUME | EXTRA_BREATH_GAIN => 1.0,
        _ => 0.0,
    }
}

/// `true` = this sample expresses a user edit rather than "back to baseline".
pub fn is_edited_value(key: &str, value: f32, default_value: f32) -> bool {
    if !value.is_finite() {
        return false;
    }
    match key {
        PITCH_EDIT | TENSION_EDIT => value != 0.0,
        EXTRA_DYN => value >= 0.0,
        EXTRA_VOLUME | EXTRA_BREATH_GAIN => (value - 1.0).abs() > 1e-6,
        _ => (value - default_value).abs() > 1e-6,
    }
}

pub fn canonical_param_key(param: &str) -> String {
    match param {
        "pitch" | PITCH_EDIT => PITCH_EDIT.to_owned(),
        "tension" | TENSION_EDIT => TENSION_EDIT.to_owned(),
        "dyn" | EXTRA_DYN => EXTRA_DYN.to_owned(),
        "volume" | EXTRA_VOLUME => EXTRA_VOLUME.to_owned(),
        "breath_gain" | EXTRA_BREATH_GAIN => EXTRA_BREATH_GAIN.to_owned(),
        other if other.starts_with("extra:") => other.to_owned(),
        other => format!("extra:{other}"),
    }
}

pub fn api_param_name(key: &str) -> &str {
    match key {
        PITCH_EDIT => "pitch",
        TENSION_EDIT => "tension",
        EXTRA_DYN => "dyn",
        EXTRA_VOLUME => "volume",
        EXTRA_BREATH_GAIN => "breath_gain",
        other => other.strip_prefix("extra:").unwrap_or(other),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunPlacement {
    pub start_sec: f64,
    /// Project seconds each value occupies; at creation = frame_period_ms / 1000.
    pub seconds_per_frame: f64,
}

impl RunPlacement {
    /// Time of the last sample (excluding the length of its own cell).
    pub fn end_sec(&self, value_count: usize) -> f64 {
        self.start_sec + value_count.saturating_sub(1) as f64 * self.seconds_per_frame
    }

    /// Half-open interval end: one cell after the last sample.
    pub fn span_end_sec(&self, value_count: usize) -> f64 {
        self.start_sec + value_count as f64 * self.seconds_per_frame
    }

    pub fn covers(&self, sec: f64, value_count: usize) -> bool {
        window_covers(sec, self.start_sec, self.span_end_sec(value_count))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlacedRun {
    /// Diagnostics/dedup. A suffix kept after geometry splitting shows only in diagnostics.
    pub id: u64,
    /// Later writer wins when runs overlap on a frame.
    pub seq: u64,
    /// Explicit edit values only; never default or original values.
    pub values: Vec<f32>,
    pub placement: RunPlacement,
}

impl PlacedRun {
    pub fn new(id: u64, seq: u64, values: Vec<f32>, placement: RunPlacement) -> Self {
        Self {
            id,
            seq,
            values,
            placement,
        }
    }

    pub fn end_sec(&self) -> f64 {
        self.placement.end_sec(self.values.len())
    }

    pub fn span_end_sec(&self) -> f64 {
        self.placement.span_end_sec(self.values.len())
    }

    /// Linearly interpolates at a project second; None when this run does not cover it.
    /// Value i owns cell i and the last value holds through its cell; coverage is
    /// [`window_covers`], shared with geometry splitting and range clearing.
    pub fn value_at_project_sec(&self, sec: f64) -> Option<f32> {
        if !sec.is_finite() || self.values.is_empty() || self.placement.seconds_per_frame <= 0.0 {
            return None;
        }
        if !self.placement.covers(sec, self.values.len()) {
            return None;
        }
        let pos = (sec - self.placement.start_sec) / self.placement.seconds_per_frame;
        let last = self.values.len() - 1;
        let lo = pos.floor().max(0.0) as usize;
        if lo >= last {
            return self.values.last().copied();
        }
        let hi = lo + 1;
        let t = (pos - lo as f64).clamp(0.0, 1.0) as f32;
        Some(self.values[lo] * (1.0 - t) + self.values[hi] * t)
    }

    /// Slices out the cells intersecting the half-open window `[lo, hi)`, cut at cell
    /// boundaries (a sample exactly on `hi` is outside; see the design notes). Original value
    /// bytes are kept and boundary samples are not resampled, so geometry ops accumulate no error.
    pub fn slice_by_project_sec(&self, lo: f64, hi: f64) -> Option<PlacedRun> {
        if self.values.is_empty() || hi - EPS < lo {
            return None;
        }
        let spf = self.placement.seconds_per_frame;
        let first = ((lo - self.placement.start_sec) / spf - POS_EPS)
            .ceil()
            .max(0.0) as usize;
        let last = ((hi - EPS - self.placement.start_sec) / spf).floor();
        if !last.is_finite() || last < first as f64 {
            return None;
        }
        let last = (last as usize).min(self.values.len() - 1);
        if first > last {
            return None;
        }
        Some(PlacedRun {
            id: self.id,
            seq: self.seq,
            values: self.values[first..=last].to_vec(),
            placement: RunPlacement {
                start_sec: self.placement.start_sec + first as f64 * spf,
                seconds_per_frame: spf,
            },
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RootParamAuthority {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub runs: BTreeMap<String, Vec<PlacedRun>>,
}

impl RootParamAuthority {
    pub fn is_empty(&self) -> bool {
        self.runs.values().all(Vec::is_empty)
    }

    pub fn run_count(&self) -> usize {
        self.runs.values().map(Vec::len).sum()
    }

    pub fn sample_count(&self) -> usize {
        self.runs
            .values()
            .flat_map(|runs| runs.iter())
            .map(|run| run.values.len())
            .sum()
    }

    pub fn has_edits(&self, key: &str) -> bool {
        self.runs.get(key).is_some_and(|runs| !runs.is_empty())
    }
}

/// Parameter-edit authority: one per root track, in project time, with a monotonic revision.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ParamAuthority {
    #[serde(default = "default_frame_period_ms")]
    pub frame_period_ms: f64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub roots: BTreeMap<String, RootParamAuthority>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub next_seq: u64,
}

impl Default for ParamAuthority {
    fn default() -> Self {
        Self {
            frame_period_ms: DEFAULT_FRAME_PERIOD_MS,
            roots: BTreeMap::new(),
            revision: 0,
            next_seq: 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthoritySanitizeReport {
    pub dropped_runs: usize,
    pub dropped_samples: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InvalidRun {
    pub reason: String,
}
