//! `ParamAuthority` store operations: write, restore, inherit, remap and run normalization.

use super::types::{
    canonical_param_key, default_value_for_key, is_edited_value, AuthoritySanitizeReport,
    InvalidRun, ParamAuthority, PlacedRun, RootParamAuthority, RunPlacement,
    DEFAULT_FRAME_PERIOD_MS, EPS, MAX_RUNS_PER_PARAM, MAX_RUN_VALUES,
};
use super::view::{
    compose_root_view, differs, display_curve, editable_display_curves, RootBaseline,
};
use crate::state::TrackParamsState;
use std::collections::BTreeMap;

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
