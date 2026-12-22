//! Sparse authoritative representation of parameter edits: only frames the user explicitly
//! changed are recorded.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/param_edit.md

use crate::state::TrackParamsState;
use serde::{Deserialize, Serialize};

/// Anchor of an edit run: which project-time / source-time window it was drawn on. Pure data
/// (a project window <-> source window mapping), so pin/unpin is reversible (see the design
/// notes).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EditAnchor {
    /// Root track this anchor lives on (project-time coordinates belong to one root).
    pub root: String,
    pub project_start_sec: f64,
    pub project_duration_sec: f64,
    pub source_start_sec: f64,
    pub source_duration_sec: f64,
    /// Reversed: source position decreases as project time increases.
    #[serde(default)]
    pub reversed: bool,
}

impl EditAnchor {
    /// Whether the window is usable for mapping (finite, positive length).
    pub fn is_valid(&self) -> bool {
        [
            self.project_start_sec,
            self.project_duration_sec,
            self.source_start_sec,
            self.source_duration_sec,
        ]
        .into_iter()
        .all(f64::is_finite)
            && self.project_duration_sec > 0.0
            && self.source_duration_sec > 0.0
    }

    /// Project seconds to source seconds. Outside the window returns `None` (no edit there);
    /// never clamp to the endpoint, which would copy the first cell across the whole blank area.
    pub fn project_to_source(&self, project_sec: f64) -> Option<f64> {
        if !self.is_valid() || !project_sec.is_finite() {
            return None;
        }
        let end = self.project_start_sec + self.project_duration_sec;
        // The right end is closed: the last output cell often lands exactly on the window end
        // (ceil rounding).
        if project_sec < self.project_start_sec - 1e-9 || project_sec > end + 1e-9 {
            return None;
        }
        let clamped = project_sec.clamp(self.project_start_sec, end);
        let fraction = (clamped - self.project_start_sec) / self.project_duration_sec;
        Some(if self.reversed {
            self.source_start_sec + self.source_duration_sec * (1.0 - fraction)
        } else {
            self.source_start_sec + self.source_duration_sec * fraction
        })
    }

    pub fn source_to_project(&self, source_sec: f64) -> Option<f64> {
        if !self.is_valid() || !source_sec.is_finite() {
            return None;
        }
        let end = self.source_start_sec + self.source_duration_sec;
        if source_sec < self.source_start_sec - 1e-9 || source_sec > end + 1e-9 {
            return None;
        }
        let clamped = source_sec.clamp(self.source_start_sec, end);
        let fraction = (clamped - self.source_start_sec) / self.source_duration_sec;
        Some(if self.reversed {
            self.project_start_sec + self.project_duration_sec * (1.0 - fraction)
        } else {
            self.project_start_sec + self.project_duration_sec * fraction
        })
    }

    /// Same window (same root, same project/source ranges, same direction).
    pub fn equivalent(&self, other: &Self) -> bool {
        self.root == other.root
            && self.reversed == other.reversed
            && [
                (self.project_start_sec, other.project_start_sec),
                (self.project_duration_sec, other.project_duration_sec),
                (self.source_start_sec, other.source_start_sec),
                (self.source_duration_sec, other.source_duration_sec),
            ]
            .into_iter()
            .all(|(a, b)| (a - b).abs() <= 1e-9)
    }
}

pub fn anchor_project_to_source(anchor: &EditAnchor, project_sec: f64) -> Option<f64> {
    anchor.project_to_source(project_sec)
}

pub fn anchor_source_to_project(anchor: &EditAnchor, source_sec: f64) -> Option<f64> {
    anchor.source_to_project(source_sec)
}

/// One contiguous user-edit run (closed interval, frame-indexed).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EditRun {
    pub first_frame: usize,
    pub values: Vec<f32>,
    /// Anchor of this run (index into `EditCurveSet::anchors`); `None` = follows the material.
    /// An index rather than an inline struct so a stroke's runs share one window (see the
    /// design notes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<u32>,
}

impl EditRun {
    /// A run that follows the material (standalone app and locked mode).
    pub fn new(first_frame: usize, values: Vec<f32>) -> Self {
        Self {
            first_frame,
            values,
            anchor: None,
        }
    }

    pub fn anchored(first_frame: usize, values: Vec<f32>, anchor: u32) -> Self {
        Self {
            first_frame,
            values,
            anchor: Some(anchor),
        }
    }

    pub fn end_frame(&self) -> usize {
        self.first_frame
            .saturating_add(self.values.len().saturating_sub(1))
    }

    pub fn contains(&self, frame: f64) -> bool {
        frame.is_finite() && frame >= self.first_frame as f64 && frame <= self.end_frame() as f64
    }

    /// Samples linearly inside the run. Never interpolates across runs: frames between runs are
    /// "no edit", and bridging them would join the user's deliberate breaks into one line.
    pub fn sample(&self, frame: f64, key: &str) -> Option<f32> {
        if self.values.is_empty() || !self.contains(frame) {
            return None;
        }
        let index = frame - self.first_frame as f64;
        let lo = index.floor().clamp(0.0, (self.values.len() - 1) as f64) as usize;
        let hi = (lo + 1).min(self.values.len() - 1);
        let fraction = (index - lo as f64).clamp(0.0, 1.0) as f32;
        let a = self.values[lo];
        let b = self.values[hi];
        if key == "pitch_edit" && (a <= 0.0 || b <= 0.0) {
            Some(a.max(b).max(0.0))
        } else {
            Some(a + (b - a) * fraction)
        }
    }
}

/// A user-edit curve indexed by source frame (plugin) or project frame (standalone app).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EditCurve {
    pub frame_ms: f64,
    pub runs: Vec<EditRun>,
}

impl EditCurve {
    pub fn new(frame_ms: f64) -> Self {
        Self {
            frame_ms,
            runs: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// Last frame (max over all layers). Not `runs.last()`: runs sort by `(first_frame, anchor)`
    /// and layers can overlap.
    pub fn end_frame(&self) -> Option<usize> {
        self.runs.iter().map(EditRun::end_frame).max()
    }

    /// Runs of one anchor layer (`None` = follows the material). Layers must be mapped
    /// separately, or one layer is read with the other's project position and the line jumps
    /// when the switch is toggled.
    pub fn runs_in_layer(&self, anchor: Option<u32>) -> impl Iterator<Item = &EditRun> {
        self.runs.iter().filter(move |run| run.anchor == anchor)
    }

    pub fn layer(&self, anchor: Option<u32>) -> Self {
        Self {
            frame_ms: self.frame_ms,
            runs: self.runs_in_layer(anchor).cloned().collect(),
        }
    }

    pub fn has_layer(&self, anchor: Option<u32>) -> bool {
        self.runs_in_layer(anchor).next().is_some()
    }

    /// Samples across all layers (legacy save migration and the app). Scans in reverse so the
    /// latest-written run wins; `partition_point` is invalid across overlapping layers.
    pub fn value_at(&self, frame: f64, key: &str) -> Option<f32> {
        if !frame.is_finite() {
            return None;
        }
        self.runs
            .iter()
            .rev()
            .find(|run| run.contains(frame))
            .and_then(|run| run.sample(frame, key))
    }

    /// Samples within one layer only; a layer has few runs, so a linear scan is correct and cheap.
    pub fn value_at_in_layer(&self, frame: f64, key: &str, anchor: Option<u32>) -> Option<f32> {
        if !frame.is_finite() {
            return None;
        }
        self.runs_in_layer(anchor)
            .find(|run| run.contains(frame))
            .and_then(|run| run.sample(frame, key))
    }

    /// Expands into a per-frame map (union / deletion evidence during capture).
    pub fn frame_values(&self) -> std::collections::BTreeMap<usize, f32> {
        let mut out = std::collections::BTreeMap::new();
        for run in &self.runs {
            for (offset, value) in run.values.iter().copied().enumerate() {
                out.insert(run.first_frame + offset, value);
            }
        }
        out
    }

    /// Rebuilds sparse runs from a per-frame map (non-default samples only).
    pub fn from_frame_values(
        frame_ms: f64,
        key: &str,
        values: std::collections::BTreeMap<usize, f32>,
    ) -> Self {
        Self::from_frame_values_in_layer(frame_ms, key, None, values)
    }

    /// Rebuilds the sparse runs of one layer from a per-frame map.
    pub fn from_frame_values_in_layer(
        frame_ms: f64,
        key: &str,
        anchor: Option<u32>,
        values: std::collections::BTreeMap<usize, f32>,
    ) -> Self {
        let mut curve = Self::new(frame_ms);
        for (frame, value) in values {
            if !is_edited_value(key, value, None, Some(default_pad_for_key(key))) {
                continue;
            }
            match curve.runs.last_mut() {
                Some(run) if run.anchor == anchor && run.end_frame().saturating_add(1) == frame => {
                    run.values.push(value);
                }
                _ => curve.runs.push(EditRun {
                    first_frame: frame,
                    values: vec![value],
                    anchor,
                }),
            }
        }
        curve
    }

    pub fn frame_values_in_layer(
        &self,
        anchor: Option<u32>,
    ) -> std::collections::BTreeMap<usize, f32> {
        let mut out = std::collections::BTreeMap::new();
        for run in self.runs_in_layer(anchor) {
            for (offset, value) in run.values.iter().copied().enumerate() {
                out.insert(run.first_frame + offset, value);
            }
        }
        out
    }

    /// All layers this curve uses: `None` (follows the material) first, the rest ascending by
    /// anchor index.
    pub fn layers(&self) -> Vec<Option<u32>> {
        let mut out: Vec<Option<u32>> = Vec::new();
        for run in &self.runs {
            if !out.contains(&run.anchor) {
                out.push(run.anchor);
            }
        }
        out.sort_by_key(|anchor| (anchor.is_some(), anchor.unwrap_or(0)));
        out
    }

    /// Runs of one layer (convenience alias of `runs_in_layer` for validation / diagnostics).
    pub fn layer_slice(&self, anchor: Option<u32>) -> Vec<&EditRun> {
        self.runs_in_layer(anchor).collect()
    }

    /// Normalizes one layer: sort by frame, merge adjacent runs, trim overlaps (later writer
    /// wins). Trimming is required because `set_lock_mode` can pin the unanchored layer onto an
    /// anchor that already has strokes.
    pub fn normalize_layer(&mut self, anchor: Option<u32>) {
        let mut mine: Vec<EditRun> = self
            .runs
            .iter()
            .filter(|run| run.anchor == anchor)
            .cloned()
            .collect();
        mine.retain(|run| !run.values.is_empty());
        mine.sort_by_key(|run| run.first_frame);
        let mut merged: Vec<EditRun> = Vec::with_capacity(mine.len());
        for run in mine {
            let mut first = run.first_frame;
            let mut values = run.values;
            if let Some(previous) = merged.last_mut() {
                let previous_end = previous.end_frame();
                if first <= previous_end {
                    // Overlap: later writer wins; trim the covered head.
                    let skip = previous_end + 1 - first;
                    if skip >= values.len() {
                        continue;
                    }
                    values.drain(..skip);
                    first = previous_end + 1;
                }
                if first == previous_end + 1 {
                    previous.values.extend(values);
                    continue;
                }
            }
            merged.push(EditRun {
                first_frame: first,
                values,
                anchor,
            });
        }
        self.runs.retain(|run| run.anchor != anchor);
        self.runs.extend(merged);
        self.runs.sort_by_key(|run| (run.first_frame, run.anchor));
    }

    pub fn normalize(&mut self) {
        for anchor in self.layers() {
            self.normalize_layer(anchor);
        }
    }

    /// Removes the given source frames from all layers: redrawing means overwrite, and clearing
    /// only the current layer would keep projecting the old anchor layer to another position.
    pub fn remove_frames_everywhere(&mut self, frames: &std::collections::BTreeSet<usize>) {
        if frames.is_empty() {
            return;
        }
        let mut next: Vec<EditRun> = Vec::with_capacity(self.runs.len());
        for run in &self.runs {
            let mut start: Option<usize> = None;
            let mut values: Vec<f32> = Vec::new();
            for (offset, value) in run.values.iter().copied().enumerate() {
                let frame = run.first_frame + offset;
                if frames.contains(&frame) {
                    if let Some(begin) = start.take() {
                        next.push(EditRun {
                            first_frame: begin,
                            values: std::mem::take(&mut values),
                            anchor: run.anchor,
                        });
                    }
                    continue;
                }
                if start.is_none() {
                    start = Some(frame);
                }
                values.push(value);
            }
            if let Some(begin) = start {
                next.push(EditRun {
                    first_frame: begin,
                    values,
                    anchor: run.anchor,
                });
            }
        }
        next.retain(|run| !run.values.is_empty());
        self.runs = next;
    }

    pub fn covers(&self, first: usize, last: usize) -> bool {
        !self.runs.is_empty()
            && self
                .runs
                .iter()
                .any(|run| run.first_frame <= first && run.end_frame() >= last)
    }

    /// Replaces [first_frame, first_frame + values.len()) with per-frame values, keeping only
    /// non-default frames (drawing a frame back to default deletes its edit; existing app
    /// semantics, also used by the save layer and compact_params).
    pub fn replace_range(&mut self, first_frame: usize, values: &[f32], key: &str) {
        self.replace_range_in_layer(first_frame, values, key, None);
    }

    /// Like [`Self::replace_range`] but touches one layer only.
    pub fn replace_range_in_layer(
        &mut self,
        first_frame: usize,
        values: &[f32],
        key: &str,
        anchor: Option<u32>,
    ) {
        if values.is_empty() {
            return;
        }
        let last = first_frame.saturating_add(values.len().saturating_sub(1));
        let mut next = Vec::<EditRun>::new();
        for run in &self.runs {
            if run.anchor != anchor || run.end_frame() < first_frame || run.first_frame > last {
                next.push(run.clone());
                continue;
            }
            if run.first_frame < first_frame {
                next.push(EditRun {
                    first_frame: run.first_frame,
                    values: run.values[..first_frame - run.first_frame].to_vec(),
                    anchor,
                });
            }
            if run.end_frame() > last {
                let skip = last + 1 - run.first_frame;
                next.push(EditRun {
                    first_frame: last + 1,
                    values: run.values[skip..].to_vec(),
                    anchor,
                });
            }
        }
        for (offset, value) in values.iter().copied().enumerate() {
            if !is_edited_value(key, value, None, None) {
                continue;
            }
            let frame = first_frame + offset;
            match next.last_mut() {
                Some(run) if run.anchor == anchor && run.end_frame().saturating_add(1) == frame => {
                    run.values.push(value);
                }
                _ => next.push(EditRun {
                    first_frame: frame,
                    values: vec![value],
                    anchor,
                }),
            }
        }
        next.retain(|run| !run.values.is_empty());
        next.sort_by_key(|run| (run.first_frame, run.anchor));
        self.runs = next;
    }

    pub fn remove_range(&mut self, first_frame: usize, last_frame: usize) {
        if first_frame > last_frame {
            return;
        }
        let mut next = Vec::new();
        for run in &self.runs {
            if run.end_frame() < first_frame || run.first_frame > last_frame {
                next.push(run.clone());
                continue;
            }
            if run.first_frame < first_frame {
                next.push(EditRun {
                    first_frame: run.first_frame,
                    values: run.values[..first_frame - run.first_frame].to_vec(),
                    anchor: run.anchor,
                });
            }
            if run.end_frame() > last_frame {
                let skip = last_frame + 1 - run.first_frame;
                next.push(EditRun {
                    first_frame: last_frame + 1,
                    values: run.values[skip..].to_vec(),
                    anchor: run.anchor,
                });
            }
        }
        next.retain(|run| !run.values.is_empty());
        self.runs = next;
    }

    pub fn remove_range_in_layer(
        &mut self,
        first_frame: usize,
        last_frame: usize,
        anchor: Option<u32>,
    ) {
        if first_frame > last_frame {
            return;
        }
        let mut next = Vec::new();
        for run in &self.runs {
            if run.anchor != anchor || run.end_frame() < first_frame || run.first_frame > last_frame
            {
                next.push(run.clone());
                continue;
            }
            if run.first_frame < first_frame {
                next.push(EditRun {
                    first_frame: run.first_frame,
                    values: run.values[..first_frame - run.first_frame].to_vec(),
                    anchor,
                });
            }
            if run.end_frame() > last_frame {
                let skip = last_frame + 1 - run.first_frame;
                next.push(EditRun {
                    first_frame: last_frame + 1,
                    values: run.values[skip..].to_vec(),
                    anchor,
                });
            }
        }
        next.retain(|run| !run.values.is_empty());
        self.runs = next;
    }

    pub fn shift_by(&mut self, delta_frames: i64) -> bool {
        let mut shifted = Vec::with_capacity(self.runs.len());
        for run in &self.runs {
            let first = run.first_frame as i64 + delta_frames;
            if first < 0 {
                return false;
            }
            shifted.push(EditRun {
                first_frame: first as usize,
                values: run.values.clone(),
                anchor: run.anchor,
            });
        }
        self.runs = shifted;
        true
    }

    /// Maps edits of a source window proportionally onto a new window (stretch). Target frames
    /// outside the old window get no edit; the result stays sparse runs.
    pub fn stretch_window(
        &self,
        old_first: f64,
        old_last: f64,
        new_first: f64,
        new_last: f64,
        key: &str,
    ) -> Self {
        if !(old_first.is_finite()
            && old_last.is_finite()
            && new_first.is_finite()
            && new_last.is_finite())
            || old_last <= old_first
            || new_last <= new_first
        {
            return self.clone();
        }
        let first = new_first.floor().max(0.0) as usize;
        let last = new_last.ceil().max(0.0) as usize;
        if last >= 1_000_000 {
            return self.clone();
        }
        let mut out = Self::new(self.frame_ms);
        let mut start: Option<usize> = None;
        let mut values = Vec::new();
        for frame in first..=last {
            let fraction = (frame as f64 - new_first) / (new_last - new_first);
            let value = if (0.0..=1.0).contains(&fraction) {
                let source = old_first + fraction * (old_last - old_first);
                self.value_at(source, key)
            } else {
                None
            };
            match (start, value) {
                (None, Some(value)) => {
                    start = Some(frame);
                    values.push(value);
                }
                (Some(_), Some(value)) => values.push(value),
                (Some(begin), None) => {
                    out.runs
                        .push(EditRun::new(begin, std::mem::take(&mut values)));
                    start = None;
                }
                (None, None) => {}
            }
        }
        if let Some(begin) = start {
            out.runs.push(EditRun::new(begin, values));
        }
        out
    }

    pub fn reverse_window(&self, first: f64, last: f64, key: &str) -> Self {
        if last <= first {
            return self.clone();
        }
        let begin = first.floor().max(0.0) as usize;
        let end = last.ceil().max(0.0) as usize;
        if end >= 1_000_000 {
            return self.clone();
        }
        let mut out = Self::new(self.frame_ms);
        let mut start: Option<usize> = None;
        let mut values = Vec::new();
        for frame in begin..=end {
            let mirrored = first + (last - frame as f64);
            let value = self.value_at(mirrored, key);
            match (start, value) {
                (None, Some(value)) => {
                    start = Some(frame);
                    values.push(value);
                }
                (Some(_), Some(value)) => values.push(value),
                (Some(begin), None) => {
                    out.runs
                        .push(EditRun::new(begin, std::mem::take(&mut values)));
                    start = None;
                }
                (None, None) => {}
            }
        }
        if let Some(begin) = start {
            out.runs.push(EditRun::new(begin, values));
        }
        out
    }
}

/// All explicit edits of one track; frame_ms shares its source with
/// TrackParamsState.frame_period_ms.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct EditCurveSet {
    pub frame_ms: f64,
    /// Deduplicated anchor table; one stroke on a clip stores one window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<EditAnchor>,
    pub curves: std::collections::BTreeMap<String, EditCurve>,
}

impl EditCurveSet {
    pub fn is_empty(&self) -> bool {
        self.curves.is_empty()
    }

    /// Anchor index of a window; appended (deduplicated by window) if missing.
    pub fn intern_anchor(&mut self, anchor: &EditAnchor) -> u32 {
        if let Some(index) = self
            .anchors
            .iter()
            .position(|known| known.equivalent(anchor))
        {
            return index as u32;
        }
        self.anchors.push(anchor.clone());
        (self.anchors.len() - 1) as u32
    }

    pub fn anchor(&self, index: u32) -> Option<&EditAnchor> {
        self.anchors.get(index as usize)
    }

    pub fn has_layer(&self, key: &str, anchor: Option<u32>) -> bool {
        self.curves
            .get(key)
            .is_some_and(|curve| curve.has_layer(anchor))
    }

    pub fn get(&self, key: &str) -> Option<&EditCurve> {
        self.curves.get(key)
    }

    pub fn has_pitch(&self) -> bool {
        self.curves
            .get("pitch_edit")
            .is_some_and(|curve| !curve.is_empty())
    }
}

/// Extracts the runs of one anchor layer (`None` = unanchored) from a curve.
pub fn runs_for_anchor(curve: &EditCurve, anchor: Option<u32>) -> impl Iterator<Item = &EditRun> {
    curve.runs_in_layer(anchor)
}

/// Whether this value expresses a user-explicit edit. For `pitch_edit`, 0 is the "back to
/// original" sentinel and any value > 0 is an explicit target, even if it equals the analyzed
/// original (a VocalShifter import can); never judge by `value ~ orig`. The `orig` parameter is
/// kept for other callers and is unused on the pitch branch. `pad` fills curves without data.
pub fn is_edited_value(key: &str, value: f32, _orig: Option<f32>, pad: Option<f32>) -> bool {
    if !value.is_finite() {
        return false;
    }
    match key {
        "pitch_edit" => value > 0.0,
        "tension_edit" => value.abs() > 1e-6,
        "extra:dyn" => value >= 0.0,
        _ => {
            let pad = pad.unwrap_or_else(|| default_pad_for_key(key));
            (value - pad).abs() > 1e-6
        }
    }
}

/// The "no data" value shared with the atlas / render parameter layer.
pub fn default_pad_for_key(key: &str) -> f32 {
    if key == "extra:volume" || key == "extra:breath_gain" {
        1.0
    } else if key == "extra:dyn" {
        -1.0
    } else {
        0.0
    }
}

fn scan_curve<F>(
    values: &[f32],
    key: &str,
    frame_ms: f64,
    curves: &mut std::collections::BTreeMap<String, EditCurve>,
    edited: F,
) where
    F: Fn(usize, f32) -> bool,
{
    let mut curve = EditCurve::new(frame_ms);
    let mut start: Option<usize> = None;
    for (frame, value) in values.iter().copied().enumerate() {
        let hit = edited(frame, value);
        match (start, hit) {
            (None, true) => start = Some(frame),
            (Some(begin), false) => {
                curve
                    .runs
                    .push(EditRun::new(begin, values[begin..frame].to_vec()));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(begin) = start {
        curve
            .runs
            .push(EditRun::new(begin, values[begin..].to_vec()));
    }
    if !curve.is_empty() {
        curves.insert(key.to_owned(), curve);
    }
}

/// Extracts the user's explicit edits from the current track view. Never reads pitch_orig /
/// dyn_orig / tension_orig as writable curves; they are only a pitch reference.
pub fn extract_edit_curves(params: &TrackParamsState) -> EditCurveSet {
    let frame_ms = if params.frame_period_ms.is_finite() && params.frame_period_ms > 0.0 {
        params.frame_period_ms
    } else {
        5.0
    };
    let mut curves = std::collections::BTreeMap::new();

    // Trust only this flag: an unedited `pitch_edit` is the analysis target curve, so differing
    // from the original does not mean the user edited it; diffing would write the analysis
    // result back as an edit. The flag is set by every real write.
    if params.pitch_edit_user_modified {
        scan_curve(
            &params.pitch_edit,
            "pitch_edit",
            frame_ms,
            &mut curves,
            |_, value| is_edited_value("pitch_edit", value, None, None),
        );
    }
    scan_curve(
        &params.tension_edit,
        "tension_edit",
        frame_ms,
        &mut curves,
        |_, value| is_edited_value("tension_edit", value, None, None),
    );
    for (name, values) in &params.extra_curves {
        let key = format!("extra:{name}");
        let pad = default_pad_for_key(&key);
        scan_curve(values, &key, frame_ms, &mut curves, |_, value| {
            is_edited_value(&key, value, None, Some(pad))
        });
    }

    EditCurveSet {
        frame_ms,
        anchors: Vec::new(),
        curves,
    }
}

/// Composes edit values into a display array: unedited frames take defaults, edited frames
/// override. `map_frame` maps an output frame to an edit-curve frame (None = no source mapping,
/// stays default); the returned bool array marks frames that came from explicit edits.
pub fn compose_curve<F>(
    key: &str,
    defaults: &[f32],
    edit: Option<&EditCurve>,
    map_frame: F,
) -> (Vec<f32>, Vec<bool>)
where
    F: FnMut(usize) -> Option<f64>,
{
    compose_curve_in_layer(key, defaults, edit, None, map_frame)
}

/// Like [`compose_curve`] but applies the runs of one layer only; the unanchored and anchored
/// layers must not be sampled together (see the design notes).
pub fn compose_curve_in_layer<F>(
    key: &str,
    defaults: &[f32],
    edit: Option<&EditCurve>,
    anchor: Option<u32>,
    mut map_frame: F,
) -> (Vec<f32>, Vec<bool>)
where
    F: FnMut(usize) -> Option<f64>,
{
    let mut values = defaults.to_vec();
    let mut edited = vec![false; values.len()];
    let Some(edit) = edit else {
        return (values, edited);
    };
    if !edit.has_layer(anchor) {
        return (values, edited);
    }
    for frame in 0..values.len() {
        let Some(source_frame) = map_frame(frame) else {
            continue;
        };
        if let Some(value) = edit.value_at_in_layer(source_frame, key, anchor) {
            values[frame] = value;
            edited[frame] = true;
        }
    }
    (values, edited)
}

/// Projects a curve onto another set of frames, keeping only edited spans (reusable by the
/// app's stretch path).
pub fn resample_curve<F>(
    curve: &EditCurve,
    key: &str,
    out_first: usize,
    out_last: usize,
    mut map_frame: F,
) -> EditCurve
where
    F: FnMut(usize) -> Option<f64>,
{
    let mut out = EditCurve::new(curve.frame_ms);
    let mut start: Option<usize> = None;
    let mut values = Vec::new();
    for frame in out_first..=out_last {
        let hit = map_frame(frame).and_then(|source| curve.value_at(source, key));
        match (start, hit) {
            (None, Some(value)) => {
                start = Some(frame);
                values.push(value);
            }
            (Some(_), Some(value)) => values.push(value),
            (Some(begin), None) => {
                out.runs
                    .push(EditRun::new(begin, std::mem::take(&mut values)));
                start = None;
            }
            (None, None) => {}
        }
    }
    if let Some(begin) = start {
        out.runs.push(EditRun::new(begin, values));
    }
    out
}

#[cfg(test)]
mod tests;
