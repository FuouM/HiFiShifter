//! Parameter-edit authority in project time: sparse runs of explicit user edits.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/param_authority.md

use crate::state::{Clip, TrackParamsState};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PITCH_EDIT: &str = "pitch_edit";
pub const TENSION_EDIT: &str = "tension_edit";
pub const EXTRA_DYN: &str = "extra:dyn";
pub const EXTRA_VOLUME: &str = "extra:volume";
pub const EXTRA_BREATH_GAIN: &str = "extra:breath_gain";

const DEFAULT_FRAME_PERIOD_MS: f64 = 5.0;
const MAX_RUN_VALUES: usize = 1_000_000;
const MAX_RUNS_PER_PARAM: usize = 65_536;

/// Quantization tolerance for time comparisons (seconds); see the design notes.
const EPS: f64 = 1e-9;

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

/// Curves the GUI / groups can edit (no analysis-derived arrays).
fn editable_display_curves(params: &TrackParamsState) -> Vec<(String, &[f32])> {
    let mut curves = vec![
        (PITCH_EDIT.to_owned(), params.pitch_edit.as_slice()),
        (TENSION_EDIT.to_owned(), params.tension_edit.as_slice()),
    ];
    curves.extend(
        params
            .extra_curves
            .iter()
            .map(|(key, values)| (format!("extra:{key}"), values.as_slice())),
    );
    curves
}

fn display_curve<'a>(params: &'a TrackParamsState, key: &str) -> Option<&'a [f32]> {
    match key {
        PITCH_EDIT => Some(params.pitch_edit.as_slice()),
        TENSION_EDIT => Some(params.tension_edit.as_slice()),
        other => other
            .strip_prefix("extra:")
            .and_then(|name| params.extra_curves.get(name))
            .map(Vec::as_slice),
    }
}

/// Whether two frames count as "user changed" (float tail noise must not create a run).
fn differs(a: f32, b: f32) -> bool {
    !a.is_finite() || !b.is_finite() || (a - b).abs() > 1e-4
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

impl ParamAuthority {
    pub fn frame_period_sec(&self) -> f64 {
        self.frame_period_ms / 1000.0
    }

    pub fn is_pristine(&self) -> bool {
        self.roots.values().all(RootParamAuthority::is_empty)
    }

    pub fn root(&self, root: &str) -> Option<&RootParamAuthority> {
        self.roots.get(root)
    }

    pub fn root_mut(&mut self, root: &str) -> &mut RootParamAuthority {
        self.roots.entry(root.to_owned()).or_default()
    }

    pub fn run_count(&self) -> usize {
        self.roots.values().map(RootParamAuthority::run_count).sum()
    }

    pub fn sample_count(&self) -> usize {
        self.roots
            .values()
            .map(RootParamAuthority::sample_count)
            .sum()
    }

    /// Serialized content hash, for assertions like I5/I7/I8 ("authority must be identical
    /// before and after the operation").
    pub fn content_hash(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        blake3::hash(&bytes).to_hex().to_string()
    }

    /// Full validation. Default values / NaN / over-long runs return an error; callers may use
    /// `Self::sanitize` to isolate per run instead.
    pub fn validate(&self) -> Result<(), String> {
        if !self.frame_period_ms.is_finite() || !(0.1..=1000.0).contains(&self.frame_period_ms) {
            return Err("invalid authority frame period".into());
        }
        for (root, authority) in &self.roots {
            for (key, runs) in &authority.runs {
                if runs.len() > MAX_RUNS_PER_PARAM {
                    return Err(format!("too many runs for {root}/{key}"));
                }
                let default_value = default_value_for_key(key);
                for run in runs {
                    validate_run(key, run, default_value)
                        .map_err(|error| format!("{root}/{key}: {}", error.reason))?;
                }
            }
        }
        Ok(())
    }

    /// Isolates bad data per run: a bad run is dropped, its root and other parameters are
    /// unaffected.
    pub fn sanitize(&mut self) -> AuthoritySanitizeReport {
        let mut report = AuthoritySanitizeReport {
            dropped_runs: 0,
            dropped_samples: 0,
        };
        if !self.frame_period_ms.is_finite() || !(0.1..=1000.0).contains(&self.frame_period_ms) {
            self.frame_period_ms = DEFAULT_FRAME_PERIOD_MS;
        }
        let mut max_seq = self.next_seq.max(1);
        for authority in self.roots.values_mut() {
            for (key, runs) in &mut authority.runs {
                let default_value = default_value_for_key(key);
                runs.retain(|run| {
                    let ok = validate_run(key, run, default_value).is_ok();
                    if !ok {
                        report.dropped_runs += 1;
                        report.dropped_samples += run.values.len();
                    } else {
                        max_seq = max_seq.max(run.seq.saturating_add(1));
                    }
                    ok
                });
                normalize_runs(runs);
            }
            authority.runs.retain(|_, runs| !runs.is_empty());
        }
        self.roots.retain(|_, authority| !authority.is_empty());
        self.next_seq = max_seq.max(1);
        report
    }

    /// Range-replace write: `present[i] == false` means the frame returns to baseline (edit
    /// removed). The only write entry: it cuts every old run intersecting
    /// `[start_frame, start_frame+len)`, then creates new runs per contiguous `present=true`
    /// segment; it never reads `pitch_orig` or diffs a whole array.
    pub fn write_range(
        &mut self,
        root: &str,
        param: &str,
        start_frame: usize,
        values: &[f32],
        present: &[bool],
        default_value: f32,
    ) -> Result<u64, String> {
        if values.len() != present.len() {
            return Err("values/present length mismatch".into());
        }
        if values.is_empty() {
            return Ok(self.revision);
        }
        if values.len() > MAX_RUN_VALUES {
            return Err("parameter write exceeds frame budget".into());
        }
        let key = canonical_param_key(param);
        let fp = self.frame_period_sec();
        if !fp.is_finite() || fp <= 0.0 {
            return Err("invalid authority frame period".into());
        }
        let start_sec = start_frame as f64 * fp;
        let end_sec = (start_frame.saturating_add(values.len())) as f64 * fp;
        let existing = self
            .roots
            .get(root)
            .and_then(|authority| authority.runs.get(&key))
            .cloned()
            .unwrap_or_default();
        let before = runs_signature(&existing);
        let mut replaced = Vec::new();
        for run in existing {
            split_outside_range(run, start_sec, end_sec, &mut replaced);
        }
        let mut changed = before != runs_signature(&replaced);

        let mut i = 0usize;
        while i < values.len() {
            if !present[i] || !is_edited_value(&key, values[i], default_value) {
                i += 1;
                continue;
            }
            let begin = i;
            while i + 1 < values.len()
                && present[i + 1]
                && is_edited_value(&key, values[i + 1], default_value)
            {
                i += 1;
            }
            let seq = self.alloc_seq();
            replaced.push(PlacedRun::new(
                seq,
                seq,
                values[begin..=i].to_vec(),
                RunPlacement {
                    start_sec: start_sec + begin as f64 * fp,
                    seconds_per_frame: fp,
                },
            ));
            changed = true;
            i += 1;
        }
        normalize_runs(&mut replaced);
        let authority = self.roots.entry(root.to_owned()).or_default();
        if replaced.is_empty() {
            authority.runs.remove(&key);
        } else {
            authority.runs.insert(key, replaced);
        }
        if authority.is_empty() {
            self.roots.remove(root);
        }
        if changed {
            self.bump_revision();
        }
        Ok(self.revision)
    }

    /// Deletes all edits in the range (right-click reset / initialize). Returns
    /// `(revision, changed)` so callers can skip empty undo points; not bounded by
    /// `project_sec` (see the design notes).
    pub fn restore_range(
        &mut self,
        root: &str,
        param: &str,
        start_frame: usize,
        frame_count: usize,
    ) -> (u64, bool) {
        if frame_count == 0 {
            return (self.revision, false);
        }
        let key = canonical_param_key(param);
        let fp = self.frame_period_sec();
        let start_sec = start_frame as f64 * fp;
        let end_sec = start_frame.saturating_add(frame_count) as f64 * fp;
        let Some(authority) = self.roots.get_mut(root) else {
            return (self.revision, false);
        };
        let Some(runs) = authority.runs.get_mut(&key) else {
            return (self.revision, false);
        };
        let before = runs_signature(runs);
        let mut kept = Vec::new();
        for run in runs.drain(..) {
            split_outside_range(run, start_sec, end_sec, &mut kept);
        }
        normalize_runs(&mut kept);
        *runs = kept;
        let changed = before != runs_signature(runs);
        if runs.is_empty() {
            authority.runs.remove(&key);
        }
        if authority.is_empty() {
            self.roots.remove(root);
        }
        if changed {
            self.bump_revision();
        }
        (self.revision, changed)
    }

    /// Whether any run exists in this range ("would this reset change anything"). Asks the
    /// runs, not the display arrays, which are derived caches.
    pub fn has_runs_in(
        &self,
        root: &str,
        param: &str,
        start_frame: usize,
        frame_count: usize,
    ) -> bool {
        if frame_count == 0 {
            return false;
        }
        let key = canonical_param_key(param);
        let fp = self.frame_period_sec();
        if !fp.is_finite() || fp <= 0.0 {
            return false;
        }
        let lo = start_frame as f64 * fp;
        let hi = start_frame.saturating_add(frame_count) as f64 * fp;
        self.roots
            .get(root)
            .and_then(|authority| authority.runs.get(&key))
            .is_some_and(|runs| {
                runs.iter().any(|run| {
                    !run.values.is_empty()
                        && run.span_end_sec() > lo + EPS
                        && run.placement.start_sec < hi - EPS
                })
            })
    }

    /// Keeps only the runs on the given roots (per-instance state trimming). One instance must
    /// not write another instance's parameters into its own state.
    pub fn retain_roots(&mut self, keep: &std::collections::BTreeSet<String>) {
        let before = self.roots.len();
        self.roots.retain(|root, _| keep.contains(root));
        if self.roots.len() != before {
            self.bump_revision();
        }
    }

    /// Folds a client-submitted display array back into the authority (project-time diff
    /// against `compose_root_view`; see the design notes). Only editable curves are compared.
    /// Returns the number of written spans (contiguous changed frame segments).
    pub fn absorb_display(
        &mut self,
        root: &str,
        incoming: &TrackParamsState,
        baseline: &RootBaseline,
        geometry_revision: u64,
    ) -> Result<usize, String> {
        let current = compose_root_view(root, self, baseline, geometry_revision);
        let mut spans = 0usize;
        for (key, values) in editable_display_curves(incoming) {
            let Some(before) = display_curve(&current.params, &key) else {
                continue;
            };
            if values.len() != before.len() {
                // A length mismatch means client and backend are not on the same project (or the
                // frame rate changed). Dropping the curve is safer than aligning to the shorter
                // side, which would silently truncate the tail.
                continue;
            }
            let default = default_value_for_key(&key);
            let mut index = 0usize;
            while index < values.len() {
                if !differs(values[index], before[index]) {
                    index += 1;
                    continue;
                }
                let begin = index;
                while index + 1 < values.len() && differs(values[index + 1], before[index + 1]) {
                    index += 1;
                }
                let end = index + 1;
                let span = &values[begin..end];
                let present = span
                    .iter()
                    .map(|value| is_edited_value(&key, *value, default))
                    .collect::<Vec<_>>();
                self.write_range(root, &key, begin, span, &present, default)?;
                spans += 1;
                index = end;
            }
        }
        Ok(spans)
    }

    /// Folds a legacy display-array-only payload into sparse runs (see the design notes for the
    /// three criteria). Returns the number of curves adopted.
    pub fn adopt_legacy_display(
        &mut self,
        root: &str,
        params: &TrackParamsState,
    ) -> Result<usize, String> {
        let source_period = params.frame_period_ms;
        if !source_period.is_finite() || (source_period - self.frame_period_ms).abs() > 1e-6 {
            return Err(format!(
                "legacy params frame period {source_period} ms does not match the authority's {} ms",
                self.frame_period_ms
            ));
        }
        let mut adopted = 0usize;
        for (key, values) in editable_display_curves(params) {
            if values.is_empty() {
                continue;
            }
            let default = default_value_for_key(&key);
            // Chunk by 1M frames: `write_range` takes at most `MAX_RUN_VALUES` samples per call,
            // and a curve that cannot be adopted is silently lost.
            for (window, chunk) in values.chunks(MAX_RUN_VALUES).enumerate() {
                let present = vec![true; chunk.len()];
                self.write_range(
                    root,
                    &key,
                    window.saturating_mul(MAX_RUN_VALUES),
                    chunk,
                    &present,
                    default,
                )?;
            }
            adopted += 1;
        }
        Ok(adopted)
    }

    /// Moves project-time curve slices to another project window (copy / paste). Takes slices
    /// rather than a window and clears the target first (see the design notes). Returns the
    /// number of runs placed.
    pub fn place_runs_from_window(
        &mut self,
        target_root: &str,
        source: (f64, f64),
        target: (f64, f64),
        runs: &BTreeMap<String, Vec<PlacedRun>>,
    ) -> usize {
        let (source_start, source_end) = source;
        let (target_start, target_end) = target;
        let source_span = source_end - source_start;
        let target_span = target_end - target_start;
        if !source_span.is_finite()
            || !target_span.is_finite()
            || source_span <= 0.0
            || target_span <= 0.0
            || !target_start.is_finite()
        {
            return 0;
        }
        let scale = target_span / source_span;
        let mut placed = 0usize;
        let mut incoming: BTreeMap<String, Vec<PlacedRun>> = BTreeMap::new();
        for (key, slices) in runs {
            for run in slices {
                let seq = self.next_seq.max(1);
                self.next_seq = seq.saturating_add(1);
                incoming
                    .entry(key.clone())
                    .or_default()
                    .push(PlacedRun::new(
                        seq,
                        seq,
                        run.values.clone(),
                        RunPlacement {
                            start_sec: target_start
                                + (run.placement.start_sec - source_start) * scale,
                            seconds_per_frame: run.placement.seconds_per_frame * scale,
                        },
                    ));
                placed += 1;
            }
        }
        let target_authority = self.root_mut(target_root);
        for existing in target_authority.runs.values_mut() {
            let mut kept = Vec::new();
            for run in existing.drain(..) {
                split_outside_range(run, target_start, target_end, &mut kept);
            }
            *existing = kept;
        }
        for (key, mut placed_runs) in incoming {
            target_authority
                .runs
                .entry(key)
                .or_default()
                .append(&mut placed_runs);
        }
        target_authority.runs.retain(|_, runs| !runs.is_empty());
        self.roots.retain(|_, authority| !authority.is_empty());
        self.bump_revision();
        placed
    }

    /// Returns the run **slices** inside a project window (for the clipboard), sorted by
    /// `(start_sec, seq, id)`; the window is in project seconds (see the design notes).
    pub fn runs_in_window(
        &self,
        root: &str,
        param: &str,
        lo_sec: f64,
        hi_sec: f64,
    ) -> Vec<PlacedRun> {
        if !lo_sec.is_finite() || !hi_sec.is_finite() || hi_sec < lo_sec {
            return Vec::new();
        }
        let key = canonical_param_key(param);
        let Some(runs) = self
            .roots
            .get(root)
            .and_then(|authority| authority.runs.get(&key))
        else {
            return Vec::new();
        };
        let mut slices = runs
            .iter()
            .filter_map(|run| run.slice_by_project_sec(lo_sec, hi_sec))
            .collect::<Vec<_>>();
        slices.sort_by_key(|run| (run.placement.start_sec.to_bits(), run.seq, run.id));
        slices
    }

    /// Clones a span of edits into another project window (host split / copy) by sampling
    /// per frame and writing back; overlap follows `write_range` (see the design notes).
    pub fn inherit_range(
        &mut self,
        root: &str,
        param: &str,
        source_start_frame: usize,
        source_frames: usize,
        target_start_frame: usize,
        target_frames: usize,
    ) -> u64 {
        if source_frames == 0 || target_frames == 0 {
            return self.revision;
        }
        let key = canonical_param_key(param);
        let fp = self.frame_period_sec();
        if !fp.is_finite() || fp <= 0.0 {
            return self.revision;
        }
        let Some(runs) = self
            .roots
            .get(root)
            .and_then(|authority| authority.runs.get(&key))
            .cloned()
        else {
            return self.revision;
        };
        let frames = target_frames.min(source_frames);
        let mut values = vec![0.0_f32; frames];
        let mut present = vec![false; frames];
        let mut any = false;
        for (index, slot) in values.iter_mut().enumerate() {
            let sec = (source_start_frame.saturating_add(index)) as f64 * fp;
            // Later writer wins, as in the `seq` rule of `compose_root_view`.
            let mut hit: Option<(u64, f32)> = None;
            for run in &runs {
                let Some(value) = run.value_at_project_sec(sec) else {
                    continue;
                };
                if hit.is_none_or(|(seq, _)| run.seq >= seq) {
                    hit = Some((run.seq, value));
                }
            }
            if let Some((_, value)) = hit {
                *slot = value;
                present[index] = true;
                any = true;
            }
        }
        if !any {
            return self.revision;
        }
        let default = default_value_for_key(&key);
        if self
            .write_range(root, param, target_start_frame, &values, &present, default)
            .is_err()
        {
            return self.revision;
        }
        self.revision
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq.max(1);
        self.next_seq = self.next_seq.saturating_add(1).max(seq + 1);
        seq
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    /// Remaps root-track identities. A unique mapping moves the whole authority; an old root
    /// left empty is removed.
    pub fn remap_roots(&mut self, mapping: &BTreeMap<String, String>) {
        let mut moved = BTreeMap::new();
        for (old, authority) in std::mem::take(&mut self.roots) {
            let target = mapping.get(&old).cloned().unwrap_or(old);
            if let Some(existing) = moved.get_mut(&target) {
                merge_root_authorities(existing, authority);
            } else {
                moved.insert(target, authority);
            }
        }
        self.roots = moved;
        self.roots.retain(|_, authority| !authority.is_empty());
        self.bump_revision();
    }
}

#[derive(Clone, Debug)]
pub struct RootParamView {
    pub root: String,
    pub params: TrackParamsState,
    /// Frame-aligned with params; a parameter without an entry is all false.
    pub edited: BTreeMap<String, Vec<bool>>,
    pub authority_revision: u64,
    pub baseline_revision: u64,
    pub geometry_revision: u64,
}

impl RootParamView {
    pub fn edited_mask(&self, param: &str) -> Vec<bool> {
        let key = canonical_param_key(param);
        let count = self
            .params
            .pitch_edit
            .len()
            .max(self.params.tension_edit.len())
            .max(
                self.params
                    .extra_curves
                    .values()
                    .map(Vec::len)
                    .max()
                    .unwrap_or(0),
            );
        self.edited
            .get(&key)
            .map(|mask| {
                let mut out = mask.clone();
                out.resize(count, false);
                out
            })
            .unwrap_or_else(|| vec![false; count])
    }

    pub fn view_hash(&self) -> String {
        let bytes = serde_json::to_vec(&(
            &self.params,
            &self.edited,
            self.authority_revision,
            self.baseline_revision,
            self.geometry_revision,
        ))
        .unwrap_or_default();
        blake3::hash(&bytes).to_hex().to_string()
    }
}

/// Analysis baseline of one root track: `pitch_orig` / `dyn_orig` indexed by project frame,
/// a pure function of content cache x current layout (see the design notes).
#[derive(Clone, Debug, Default)]
pub struct RootBaseline {
    pub frame_period_ms: f64,
    /// The clip layout this array was arranged for (`build_root_pitch_layout_key`).
    pub layout_key: Option<String>,
    /// Content key (`build_root_pitch_key`): only answers "must analysis rerun".
    pub content_key: Option<String>,
    pub pitch_orig: Vec<f32>,
    pub dyn_orig: Vec<f32>,
    /// Legacy field (kernel `project.rs` states it never took part in rendering); carried with
    /// saves only.
    pub tension_orig: Vec<f32>,
    pub pitch_key: Option<String>,
    pub dyn_key: Option<String>,
    pub ready: bool,
    pub revision: u64,
    /// While analysis is unfinished the previous complete baseline is kept; this flag is a UI
    /// hint only and does not take part in composition.
    pub analysis_pending: bool,
    /// Track settings that are not part of the frame grid (static vocoder parameters:
    /// `breath_enabled` / `synth_mode` / `hifigan_tension` ...). They live in the baseline
    /// because `compose_root_view` only sees authority + baseline; any new such field must join
    /// the carry list of `display()` (see the design notes).
    pub extra_params: BTreeMap<String, f64>,
}

impl RootBaseline {
    pub fn from_params(params: &TrackParamsState) -> Self {
        Self {
            frame_period_ms: if params.frame_period_ms.is_finite() && params.frame_period_ms > 0.0 {
                params.frame_period_ms
            } else {
                DEFAULT_FRAME_PERIOD_MS
            },
            // The layout key travels with the parameter table: the assembler writes it into
            // `TrackParamsState` (see `crate::editor::pitch_ledger::apply_assembled_pitch`);
            // carry it as is. It must not be left `None` (see the design notes).
            layout_key: params.pitch_layout_key.clone(),
            content_key: params.pitch_orig_key.clone(),
            pitch_orig: params.pitch_orig.clone(),
            dyn_orig: params.dyn_orig.clone(),
            tension_orig: params.tension_orig.clone(),
            pitch_key: params.pitch_orig_key.clone(),
            dyn_key: params.dyn_orig_key.clone(),
            ready: !params.pitch_orig.is_empty()
                || params.pitch_edit.iter().any(|value| *value > 0.0)
                || !params.dyn_orig.is_empty()
                || !params.tension_orig.is_empty(),
            revision: 1,
            analysis_pending: false,
            // Track settings travel with the baseline: not curves, but the display must carry them.
            extra_params: params
                .extra_params
                .iter()
                .map(|(key, value)| (key.clone(), *value))
                .collect(),
        }
    }

    /// Stamps a layout key on this baseline: test fixtures only. In production the layout key
    /// has exactly one source, the one computed during assembly.
    #[cfg(test)]
    pub fn with_layout_for_tests(mut self, layout_key: String) -> Self {
        self.layout_key = Some(layout_key);
        self
    }

    /// Derives a baseline from a display array: test fixtures and the legacy capture path only.
    /// It fills `pitch_orig` from `pitch_edit` ("user edits frozen into originals"), so it must
    /// never run on the live path, whose baseline comes from the content cache (`baseline_for`).
    pub fn from_display(params: &TrackParamsState) -> Self {
        let mut baseline = Self::from_params(params);
        if baseline.pitch_orig.is_empty() && !params.pitch_edit.is_empty() {
            baseline.pitch_orig = params.pitch_edit.clone();
        }
        if baseline.dyn_orig.is_empty() {
            if let Some(curve) = params.extra_curves.get("dyn") {
                if curve.iter().any(|value| *value >= 0.0) {
                    baseline.dyn_orig = curve.clone();
                }
            }
        }
        baseline.ready = true;
        baseline
            .pitch_key
            .get_or_insert_with(|| "display".to_owned());
        baseline.dyn_key.get_or_insert_with(|| "display".to_owned());
        baseline.revision = 1;
        baseline
    }

    pub fn from_timeline(timeline: &crate::state::TimelineState) -> BTreeMap<String, Self> {
        timeline
            .params_by_root_track
            .iter()
            .map(|(root, params)| (root.clone(), Self::from_params(params)))
            .collect()
    }

    pub fn frame_count(&self) -> usize {
        self.pitch_orig
            .len()
            .max(self.dyn_orig.len())
            .max(self.tension_orig.len())
    }

    pub fn is_ready(&self) -> bool {
        self.ready
            && self.frame_period_ms.is_finite()
            && (0.1..=1000.0).contains(&self.frame_period_ms)
            && (self.pitch_key.is_some() || !self.pitch_orig.is_empty())
    }

    pub fn is_ready_for(&self, key: &str) -> bool {
        match key {
            PITCH_EDIT => self.is_ready(),
            EXTRA_DYN => self.ready && self.dyn_key.is_some(),
            TENSION_EDIT => self.ready,
            _ => self.ready,
        }
    }

    /// Display arrays of the baseline layer: unedited frames are the derived originals.
    /// Invariant: track settings outside the frame grid (`extra_params`, `frame_period_ms`)
    /// must be carried over, guarded by `scripts/checks/check-effect-params-survive-compose.py`.
    pub fn display(&self) -> TrackParamsState {
        let count = self.frame_count();
        let pitch_orig = self.pitch_orig.clone();
        let mut params = TrackParamsState {
            frame_period_ms: self.frame_period_ms,
            pitch_orig: pitch_orig.clone(),
            dyn_orig: self.dyn_orig.clone(),
            tension_orig: self.tension_orig.clone(),
            pitch_orig_key: self.pitch_key.clone(),
            // The layout key must be carried out as is: it is the only answer to "which layout
            // this curve belongs to" and the three-state is derived from it (see
            // `crate::editor::pitch_ledger`).
            pitch_layout_key: self.layout_key.clone(),
            dyn_orig_key: self.dyn_key.clone(),
            extra_params: self
                .extra_params
                .iter()
                .map(|(key, value)| (key.clone(), *value))
                .collect(),
            ..Default::default()
        };
        // 0 is the only "unedited" sentinel; `compose_root_view` overwrites it with runs.
        // Do not copy the whole pitch_orig in: that would disguise the baseline as user-owned.
        params.pitch_edit = vec![0.0; count];
        params.tension_edit = vec![0.0; count];
        params
            .extra_curves
            .insert("dyn".to_owned(), vec![-1.0; count]);
        params
    }
}

/// Frame-index range `[lo, hi)` a run can cover (conservative superset, one cell of slack on
/// each end; see the design notes).
fn run_frame_window(run: &PlacedRun, frame_period_ms: f64, count: usize) -> std::ops::Range<usize> {
    if count == 0 {
        return 0..0;
    }
    let fp = frame_period_ms.max(0.1);
    let to_frame = |sec: f64| sec * 1000.0 / fp;
    let lo = to_frame(run.placement.start_sec).floor();
    // `span_end_sec` is the half-open end: the last cell still belongs to the run, so ceil + 1.
    let hi = to_frame(run.span_end_sec()).ceil() + 1.0;
    if !lo.is_finite() || !hi.is_finite() || hi <= 0.0 {
        return 0..0;
    }
    let lo = (lo.max(0.0) as usize).min(count);
    let hi = (hi.max(0.0) as usize).min(count);
    lo..hi.max(lo)
}

/// Composes the single display view from authority + baseline. Pure: reads no settings, writes
/// no state, independent of call order.
pub fn compose_root_view(
    root: &str,
    authority: &ParamAuthority,
    baseline: &RootBaseline,
    geometry_revision: u64,
) -> RootParamView {
    let mut params = baseline.display();
    let fp = if authority.frame_period_ms.is_finite() && authority.frame_period_ms > 0.0 {
        authority.frame_period_ms
    } else {
        baseline.frame_period_ms
    };
    // Authority runs can be longer than the analysis baseline (draw first, analyze later, or a
    // cold start with only saved runs), so the frame count is decided by both.
    let authority_frames = authority
        .root(root)
        .map(|root_authority| {
            root_authority
                .runs
                .values()
                .flat_map(|runs| runs.iter())
                // Size by span_end, not the last sample: a run stores cells and the last cell
                // extends to `span_end_sec`.
                .map(|run| (run.span_end_sec() * 1000.0 / fp.max(0.1)).ceil() as usize)
                .max()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    // Cap: run positions come from saves/host and can be huge; the display array must never be
    // sized by an out-of-range run (one restore could allocate gigabytes). 1M frames matches the
    // kernel's existing parameter-frame budget.
    const MAX_VIEW_FRAMES: usize = 1_000_000;
    let count = baseline
        .frame_count()
        .max(params.pitch_edit.len())
        .max(params.tension_edit.len())
        .max(authority_frames)
        .min(MAX_VIEW_FRAMES);
    if count > 0 {
        params.pitch_edit.resize(count, 0.0);
        params.tension_edit.resize(count, 0.0);
        params
            .extra_curves
            .insert("dyn".to_owned(), vec![-1.0; count]);
    }
    let mut edited: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    let Some(root_authority) = authority.roots.get(root) else {
        params.pitch_edit_user_modified = false;
        return RootParamView {
            root: root.to_owned(),
            params,
            edited,
            authority_revision: authority.revision,
            baseline_revision: baseline.revision,
            geometry_revision,
        };
    };
    for (key, runs) in &root_authority.runs {
        if count == 0 {
            break;
        }
        let mut ordered = runs.iter().collect::<Vec<_>>();
        ordered.sort_by_key(|run| (run.seq, run.id));
        let mask = edited
            .entry(key.clone())
            .or_insert_with(|| vec![false; count]);
        for run in ordered {
            // Scan only the frames this run covers ([`run_frame_window`]); `0..count` made the
            // cost frames x runs on every parameter fetch (see the design notes).
            for frame in run_frame_window(run, fp, count) {
                let sec = frame as f64 * fp / 1000.0;
                let Some(mut value) = run.value_at_project_sec(sec) else {
                    continue;
                };
                if !is_edited_value(key, value, default_value_for_key(key)) {
                    continue;
                }
                match key.as_str() {
                    PITCH_EDIT => params.pitch_edit[frame] = value,
                    TENSION_EDIT => params.tension_edit[frame] = value,
                    EXTRA_DYN => {
                        value = value.max(0.0);
                        params
                            .extra_curves
                            .entry("dyn".to_owned())
                            .or_insert_with(|| vec![-1.0; count])[frame] = value;
                    }
                    other => {
                        let name = other.strip_prefix("extra:").unwrap_or(other).to_owned();
                        params
                            .extra_curves
                            .entry(name)
                            .or_insert_with(|| vec![default_value_for_key(other); count])[frame] =
                            value;
                    }
                }
                mask[frame] = true;
            }
        }
    }
    params.pitch_edit_user_modified = root_authority.has_edits(PITCH_EDIT);
    RootParamView {
        root: root.to_owned(),
        params,
        edited,
        authority_revision: authority.revision,
        baseline_revision: baseline.revision,
        geometry_revision,
    }
}

/// Slices the clip-local arrays out of the root view. Windowing without rebuilding curves
/// mirrors the app's root-array semantics.
pub fn compose_clip_params(
    view: &RootParamView,
    clip: &Clip,
    frame_period_ms: f64,
) -> TrackParamsState {
    let fp = if frame_period_ms.is_finite() && frame_period_ms > 0.0 {
        frame_period_ms
    } else {
        view.params.frame_period_ms
    };
    // The window must match the writer: `schedule.rs` writes clip content from `round(start)`;
    // slicing with `floor` would shift the baseline one frame early (5 ms; app path only, as
    // ARA start is always 0).
    let (start, end) = crate::frame_grid::clip_frame_window(clip.start_sec, clip.length_sec, fp);
    let slice = |values: &[f32], pad: f32| -> Vec<f32> {
        (start..end)
            .map(|index| values.get(index).copied().unwrap_or(pad))
            .collect()
    };
    // An empty array means "this layer has no baseline", not a column of zeros: padding an
    // empty dyn_orig with 0 would resolve the DYN -1 sentinel to 0 dB and mute the clip, and a
    // zero pitch_orig would pass "missing F0" off as a valid source curve. Non-empty but
    // shorter curves are still zero-padded to avoid out-of-bounds sampling.
    let slice_optional = |values: &[f32]| -> Vec<f32> {
        if values.is_empty() {
            Vec::new()
        } else {
            slice(values, 0.0)
        }
    };
    let mut out = TrackParamsState {
        frame_period_ms: fp,
        pitch_orig: slice_optional(&view.params.pitch_orig),
        pitch_edit: slice(&view.params.pitch_edit, 0.0),
        pitch_edit_user_modified: view.params.pitch_edit_user_modified,
        tension_orig: slice_optional(&view.params.tension_orig),
        tension_edit: slice(&view.params.tension_edit, 0.0),
        ..Default::default()
    };
    out.dyn_orig = slice_optional(&view.params.dyn_orig);
    for (key, curve) in &view.params.extra_curves {
        out.extra_curves.insert(
            key.clone(),
            slice(curve, default_value_for_key(&canonical_param_key(key))),
        );
    }
    out.extra_params = view.params.extra_params.clone();
    out
}

fn validate_run(key: &str, run: &PlacedRun, default_value: f32) -> Result<(), InvalidRun> {
    if run.values.is_empty() {
        return Err(InvalidRun {
            reason: "empty run".into(),
        });
    }
    if run.values.len() > MAX_RUN_VALUES {
        return Err(InvalidRun {
            reason: "run exceeds frame budget".into(),
        });
    }
    if !run.placement.start_sec.is_finite() || run.placement.start_sec < 0.0 {
        return Err(InvalidRun {
            reason: "invalid run start".into(),
        });
    }
    if !run.placement.seconds_per_frame.is_finite() || run.placement.seconds_per_frame <= 0.0 {
        return Err(InvalidRun {
            reason: "invalid run seconds_per_frame".into(),
        });
    }
    if run
        .values
        .iter()
        .any(|value| !value.is_finite() || value.abs() > 10000.0)
    {
        return Err(InvalidRun {
            reason: "non-finite or out-of-range value".into(),
        });
    }
    if run
        .values
        .iter()
        .any(|value| !is_edited_value(key, *value, default_value))
    {
        return Err(InvalidRun {
            reason: "run contains a default / unedited value".into(),
        });
    }
    Ok(())
}

fn runs_signature(runs: &[PlacedRun]) -> Vec<(u64, u64, usize, u64, u64)> {
    runs.iter()
        .map(|run| {
            (
                run.id,
                run.seq,
                run.values.len(),
                run.placement.start_sec.to_bits(),
                run.placement.seconds_per_frame.to_bits(),
            )
        })
        .collect()
}

fn normalize_runs(runs: &mut Vec<PlacedRun>) {
    runs.sort_by_key(|run| (run.placement.start_sec.to_bits(), run.seq, run.id));
    runs.dedup_by(|a, b| {
        a.id == b.id && a.seq == b.seq && a.placement == b.placement && a.values == b.values
    });
}

/// Cuts the samples where a run intersects `[lo, hi)`; the left/right remnants outside stay.
fn split_outside_range(run: PlacedRun, lo: f64, hi: f64, out: &mut Vec<PlacedRun>) {
    if run.values.is_empty() {
        return;
    }
    let run_lo = run.placement.start_sec;
    let run_hi = run.span_end_sec();
    if run_hi <= lo + EPS || run_lo >= hi - EPS {
        out.push(run);
        return;
    }
    if let Some(left) = run.slice_by_project_sec(run_lo, lo - EPS) {
        if left.end_sec() < lo - EPS {
            out.push(left);
        }
    }
    if let Some(right) = run.slice_by_project_sec(hi, run_hi) {
        if right.placement.start_sec >= hi - EPS {
            out.push(right);
        }
    }
}

fn merge_root_authorities(target: &mut RootParamAuthority, source: RootParamAuthority) {
    for (key, mut runs) in source.runs {
        target.runs.entry(key).or_default().append(&mut runs);
    }
    for runs in target.runs.values_mut() {
        normalize_runs(runs);
    }
}

#[cfg(test)]
mod tests;
