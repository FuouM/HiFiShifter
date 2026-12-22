//! Host geometry change to parameter-run placement transform. Lock only affects one geometry
//! transaction: `placement` and boundary splits change, `values` never do.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/param_geometry.md

use super::param_authority::{ParamAuthority, PlacedRun, RootParamAuthority, RunPlacement};
use crate::state::Clip;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const EPS: f64 = 1e-9;

/// Stable identity of host geometry: item GUID first, then region key, then `clip:{id}` as a
/// last resort (see the design notes for why not `clip.id`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GeometryKey(String);

impl GeometryKey {
    pub fn item(guid: &str) -> Self {
        Self(format!("item:{guid}"))
    }
    pub fn region(key: u64) -> Self {
        Self(format!("region:{key}"))
    }
    pub fn clip(id: &str) -> Self {
        Self(format!("clip:{id}"))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Display for GeometryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Geometry facts of one clip on the project timeline. Identity prefers the item GUID;
/// ARA-only uses a stable fingerprint.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClipGeometry {
    pub key: GeometryKey,
    pub root: String,
    pub project_start: f64,
    pub project_duration: f64,
    pub source_start: f64,
    /// Source window span (seconds). A looping source's window is `[anchor, media end)`, so this
    /// is not `project_duration x rate` (that holds only for non-looping clips).
    pub source_duration: f64,
    /// Effective playback rate (`Clip::playback_rate`, item rate x take rate), a host reading
    /// that must not be derived as `source_duration / project_duration` (see the design notes).
    /// Same function as the render key ([`crate::render_key::clip_playback_rate`]): invalid
    /// values count as 1.0.
    pub rate: f64,
    pub reversed: bool,
    pub loop_enabled: bool,
    pub source_id: String,
    #[serde(default)]
    pub last_seen_epoch: u64,
}

impl ClipGeometry {
    pub fn project_end(&self) -> f64 {
        self.project_start + self.project_duration
    }

    pub fn source_end(&self) -> f64 {
        self.source_start + self.source_duration
    }

    pub fn is_well_formed(&self) -> bool {
        self.project_start.is_finite()
            && self.project_duration.is_finite()
            && self.project_duration > 0.0
            && self.source_start.is_finite()
            && self.source_duration.is_finite()
            && self.source_duration > 0.0
            && self.rate.is_finite()
            && self.rate > 0.0
            && !self.source_id.is_empty()
    }

    /// One-line geometry readout: `pos=...+... src=[...+...] rate=... loop=... rev=...`, so a
    /// "lock did not take effect" report shows which window term drove the classification.
    pub fn trace_facts(&self) -> String {
        format!(
            "pos={:.6}+{:.6} src=[{:.6}+{:.6}] rate={:.6} loop={} rev={}",
            self.project_start,
            self.project_duration,
            self.source_start,
            self.source_duration,
            self.rate,
            self.loop_enabled,
            self.reversed
        )
    }

    pub fn from_clip(clip: &Clip, root: &str, key: GeometryKey) -> Self {
        let source_start = clip.source_start_sec.max(0.0);
        let source_end = clip
            .source_end_sec
            .max(source_start + clip.length_sec.max(0.0) * clip.playback_rate.abs() as f64);
        let source_duration = (source_end - source_start).max(0.0);
        Self {
            key,
            root: root.to_owned(),
            project_start: clip.start_sec,
            project_duration: clip.length_sec,
            source_start,
            source_duration,
            // A host reading, not a quotient: see the `rate` field.
            rate: crate::render_key::clip_playback_rate(clip),
            reversed: clip.reversed,
            loop_enabled: clip.loop_enabled,
            source_id: clip.source_path.clone().unwrap_or_default(),
            last_seen_epoch: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeometryWindow {
    pub start_sec: f64,
    pub duration_sec: f64,
}

impl GeometryWindow {
    pub fn new(start_sec: f64, duration_sec: f64) -> Self {
        Self {
            start_sec,
            duration_sec,
        }
    }
    pub fn end_sec(self) -> f64 {
        self.start_sec + self.duration_sec
    }
    pub fn is_valid(self) -> bool {
        self.start_sec.is_finite() && self.duration_sec.is_finite() && self.duration_sec > 0.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum GeometryOp {
    Replace,
    Move {
        old: GeometryWindow,
        new: GeometryWindow,
    },
    Stretch {
        old: GeometryWindow,
        new: GeometryWindow,
    },
    TrimOrNone,
    /// Native/host copy: duplicate the source window into the target window.
    Copy {
        source: GeometryWindow,
        target: GeometryWindow,
    },
}

impl GeometryOp {
    pub fn is_move_or_stretch(&self) -> bool {
        matches!(self, Self::Move { .. } | Self::Stretch { .. })
    }
}

/// Classification aligned with the standalone app (contract in the design notes): rate and
/// project duration both change => Stretch; source window unchanged and project start changed
/// => Move; anything else (trim / split / slip / reverse / loop / section / new source) moves
/// no parameters. All comparisons go through `host_value::compatible`.
pub fn classify(old: &ClipGeometry, new: &ClipGeometry) -> GeometryOp {
    use crate::host_value::compatible;
    if old.source_id != new.source_id {
        return GeometryOp::Replace;
    }
    if !old.is_well_formed() || !new.is_well_formed() {
        return GeometryOp::TrimOrNone;
    }
    let rate_changed = !compatible(old.rate, new.rate);
    let source_start_changed = !compatible(old.source_start, new.source_start);
    let source_duration_changed = !compatible(old.source_duration, new.source_duration);
    if rate_changed && !compatible(old.project_duration, new.project_duration) {
        return GeometryOp::Stretch {
            old: GeometryWindow::new(old.project_start, old.project_duration),
            new: GeometryWindow::new(new.project_start, new.project_duration),
        };
    }
    if !source_start_changed
        && !source_duration_changed
        && (old.root != new.root || !compatible(old.project_start, new.project_start))
    {
        return GeometryOp::Move {
            old: GeometryWindow::new(old.project_start, old.project_duration),
            new: GeometryWindow::new(new.project_start, new.project_duration),
        };
    }
    GeometryOp::TrimOrNone
}

/// A confirmed geometry change; `priority` deterministically resolves overlapping windows.
#[derive(Clone, Debug, PartialEq)]
pub struct GeometryDelta {
    pub key: GeometryKey,
    pub old_root: String,
    pub new_root: String,
    pub old: GeometryWindow,
    pub new: GeometryWindow,
    pub op: GeometryOp,
    pub priority: u64,
    pub order: u64,
}

impl GeometryDelta {
    pub fn from_geometry(old: &ClipGeometry, new: &ClipGeometry, order: u64) -> Option<Self> {
        let op = classify(old, new);
        if !op.is_move_or_stretch() {
            return None;
        }
        let (old_window, new_window) = match &op {
            GeometryOp::Move { old, new } | GeometryOp::Stretch { old, new } => (*old, *new),
            _ => return None,
        };
        if !old_window.is_valid() || !new_window.is_valid() {
            return None;
        }
        Some(Self {
            key: new.key.clone(),
            old_root: old.root.clone(),
            new_root: new.root.clone(),
            old: old_window,
            new: new_window,
            op,
            priority: 0,
            order,
        })
    }

    fn contains_old(&self, sec: f64) -> bool {
        // Half-open window `[start, end)`: a sample exactly on `end` is the next material's first
        // cell. Same criterion as `param_authority::window_covers`.
        crate::editor::param_authority::window_covers(sec, self.old.start_sec, self.old.end_sec())
    }

    fn rank(&self) -> (u64, u64) {
        (self.priority, self.order)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransformReport {
    pub affected_runs: usize,
    pub split_runs: usize,
    pub cleared_runs: usize,
    pub dropped_frames: usize,
    pub unknown: usize,
    pub applied_deltas: usize,
    /// Root tracks this geometry transaction touched (old and new sides). Not derived from
    /// `authority.roots`: a stretch can land on a root that never had a line (see the design
    /// notes).
    pub touched_roots: std::collections::BTreeSet<String>,
}

impl TransformReport {
    pub fn is_empty(&self) -> bool {
        self.affected_runs == 0 && self.split_runs == 0 && self.cleared_runs == 0
    }
}

/// Applies all Move/Stretch deltas as one atomic transaction: all or nothing for the authority.
pub fn apply_geometry_transaction(
    authority: &mut ParamAuthority,
    deltas: &[GeometryDelta],
) -> Result<TransformReport, String> {
    // Record which roots changed before any early return: the three early returns below yield an
    // empty report, yet callers still need to know which roots must reassemble (see
    // `TransformReport::touched_roots`).
    let touched_roots = deltas
        .iter()
        .flat_map(|delta| [delta.old_root.clone(), delta.new_root.clone()])
        .filter(|root| !root.is_empty())
        .collect::<std::collections::BTreeSet<_>>();
    let active = deltas
        .iter()
        .filter(|delta| {
            delta.op.is_move_or_stretch()
                && delta.old.is_valid()
                && delta.new.is_valid()
                && !delta.old_root.is_empty()
                && !delta.new_root.is_empty()
        })
        .collect::<Vec<_>>();
    let copies = deltas
        .iter()
        .filter(|delta| matches!(delta.op, GeometryOp::Copy { .. }))
        .collect::<Vec<_>>();
    if active.is_empty() && copies.is_empty() {
        return Ok(TransformReport {
            touched_roots,
            ..Default::default()
        });
    }
    // With no edits the transaction must be a pure no-op: otherwise a clip move on a track with
    // no line would bump authority.revision, part of the render guard, and supersede in-flight
    // renders.
    if authority.roots.is_empty() {
        return Ok(TransformReport {
            touched_roots,
            ..Default::default()
        });
    }
    let mut report = TransformReport {
        touched_roots,
        ..Default::default()
    };
    let mut kept_by_root = BTreeMap::<String, RootParamAuthority>::new();
    let mut moved_by_root = BTreeMap::<String, RootParamAuthority>::new();
    let roots = authority
        .roots
        .keys()
        .cloned()
        .chain(
            active
                .iter()
                .flat_map(|d| [d.old_root.clone(), d.new_root.clone()]),
        )
        .collect::<BTreeSet<_>>();
    let mut seq_cursor = authority.next_seq.max(1);

    for root in roots {
        let source = authority.roots.get(&root).cloned().unwrap_or_default();
        let root_deltas = active
            .iter()
            .copied()
            .filter(|delta| delta.old_root == root)
            .collect::<Vec<_>>();
        for (key, runs) in &source.runs {
            for run in runs {
                let (segments, split) = partition_run(run, &root_deltas);
                report.split_runs += split;
                for (target, segment) in segments {
                    if let Some(delta) = target {
                        let Some(transformed) = transform_segment(segment, delta, &mut seq_cursor)
                        else {
                            report.dropped_frames += 1;
                            continue;
                        };
                        report.affected_runs += 1;
                        moved_by_root
                            .entry(delta.new_root.clone())
                            .or_default()
                            .runs
                            .entry(key.clone())
                            .or_default()
                            .push(transformed);
                    } else {
                        kept_by_root
                            .entry(root.clone())
                            .or_default()
                            .runs
                            .entry(key.clone())
                            .or_default()
                            .push(segment);
                    }
                }
            }
        }
    }

    // App batch semantics: old edits in the target window are cleared first; moved runs go in last.
    for delta in &active {
        if let Some(root) = kept_by_root.get_mut(&delta.new_root) {
            for runs in root.runs.values_mut() {
                let mut kept = Vec::new();
                for run in runs.drain(..) {
                    let before = kept.len();
                    clear_run_window(run, delta.new.start_sec, delta.new.end_sec(), &mut kept);
                    if kept.len() == before {
                        // This run lies entirely inside the target window.
                        report.cleared_runs += 1;
                    } else if kept.len() > before + 1 {
                        report.cleared_runs += 1;
                    }
                }
                *runs = kept;
            }
            root.runs.retain(|_, runs| !runs.is_empty());
        }
    }
    for (root, moved) in moved_by_root {
        let target = kept_by_root.entry(root).or_default();
        for (key, mut runs) in moved.runs {
            target.runs.entry(key).or_default().append(&mut runs);
        }
    }

    for root in kept_by_root.values_mut() {
        for runs in root.runs.values_mut() {
            runs.sort_by_key(|run| (run.placement.start_sec.to_bits(), run.seq, run.id));
        }
    }
    let mut candidate = ParamAuthority {
        frame_period_ms: authority.frame_period_ms,
        roots: kept_by_root,
        revision: authority.revision,
        next_seq: seq_cursor.max(authority.next_seq),
    };
    candidate.roots.retain(|_, root| !root.is_empty());
    let sanitize = candidate.sanitize();
    if sanitize.dropped_runs > 0 {
        return Err(format!(
            "geometry transaction produced {} invalid run(s); the authority was left unchanged",
            sanitize.dropped_runs
        ));
    }
    // Ghost guard: every frame of a Move/Stretch must land at the new position; a dropped frame
    // (e.g. negative target start) would leave an unmovable ghost at the old position. Better to
    // skip the whole stroke than leave half a line.
    if report.dropped_frames > 0 {
        return Err(format!(
            "geometry transaction would drop {} frame(s); the authority was left unchanged",
            report.dropped_frames
        ));
    }
    report.applied_deltas += active.len();
    // Copy runs on the moved targets, but its source data is the snapshot from before the
    // transaction.
    if !copies.is_empty() {
        let source_snapshot = authority.clone();
        for delta in &copies {
            let GeometryOp::Copy { source, target } = delta.op else {
                continue;
            };
            report.affected_runs += copy_runs_from_window(
                &source_snapshot,
                &mut candidate,
                &delta.old_root,
                source,
                &delta.new_root,
                target,
            );
            report.applied_deltas += 1;
        }
    }
    candidate.revision = authority.revision.saturating_add(1);
    candidate.next_seq = candidate.next_seq.max(authority.next_seq);
    *authority = candidate;
    Ok(report)
}

fn copy_runs_from_window(
    source: &ParamAuthority,
    target: &mut ParamAuthority,
    source_root: &str,
    source_window: GeometryWindow,
    target_root: &str,
    target_window: GeometryWindow,
) -> usize {
    let mut copied = RootParamAuthority::default();
    let mut count = 0usize;
    let Some(root) = source.root(source_root) else {
        return 0;
    };
    let scale = target_window.duration_sec / source_window.duration_sec;
    for (key, runs) in &root.runs {
        for run in runs {
            let Some(segment) =
                run.slice_by_project_sec(source_window.start_sec, source_window.end_sec())
            else {
                continue;
            };
            let seq = target.next_seq.max(1);
            target.next_seq = seq.saturating_add(1);
            copied
                .runs
                .entry(key.clone())
                .or_default()
                .push(PlacedRun::new(
                    seq,
                    seq,
                    segment.values,
                    RunPlacement {
                        start_sec: target_window.start_sec
                            + (segment.placement.start_sec - source_window.start_sec) * scale,
                        seconds_per_frame: segment.placement.seconds_per_frame * scale,
                    },
                ));
            count += 1;
        }
    }
    let target_root_authority = target.root_mut(target_root);
    for runs in target_root_authority.runs.values_mut() {
        let mut kept = Vec::new();
        for run in runs.drain(..) {
            clear_run_window(
                run,
                target_window.start_sec,
                target_window.end_sec(),
                &mut kept,
            );
        }
        *runs = kept;
    }
    for (key, mut runs) in copied.runs {
        target_root_authority
            .runs
            .entry(key)
            .or_default()
            .append(&mut runs);
    }
    target_root_authority
        .runs
        .retain(|_, runs| !runs.is_empty());
    target.roots.retain(|_, root| !root.is_empty());
    count
}

/// Copy/paste: maps runs of the source project window onto the target window, clearing the
/// target range first.
pub fn copy_geometry_window(
    authority: &mut ParamAuthority,
    source_root: &str,
    source_window: GeometryWindow,
    target_root: &str,
    target_window: GeometryWindow,
) -> Result<TransformReport, String> {
    if !source_window.is_valid() || !target_window.is_valid() {
        return Err("invalid copy window".into());
    }
    if (source_window.duration_sec - target_window.duration_sec).abs() <= EPS {
        // A pure position copy uses the same affine formula.
    }
    let source = authority.root(source_root).cloned().unwrap_or_default();
    let mut copied = RootParamAuthority::default();
    let mut report = TransformReport {
        applied_deltas: 1,
        ..Default::default()
    };
    let scale = target_window.duration_sec / source_window.duration_sec;
    for (key, runs) in &source.runs {
        for run in runs {
            let Some(segment) =
                run.slice_by_project_sec(source_window.start_sec, source_window.end_sec())
            else {
                continue;
            };
            let seq = authority.next_seq.max(1);
            authority.next_seq = seq.saturating_add(1);
            let new_start = target_window.start_sec
                + (segment.placement.start_sec - source_window.start_sec) * scale;
            copied
                .runs
                .entry(key.clone())
                .or_default()
                .push(PlacedRun::new(
                    seq,
                    seq,
                    segment.values,
                    RunPlacement {
                        start_sec: new_start,
                        seconds_per_frame: segment.placement.seconds_per_frame * scale,
                    },
                ));
            report.affected_runs += 1;
        }
    }
    let target = authority.root_mut(target_root);
    for runs in target.runs.values_mut() {
        let mut kept = Vec::new();
        for run in runs.drain(..) {
            clear_run_window(
                run,
                target_window.start_sec,
                target_window.end_sec(),
                &mut kept,
            );
        }
        *runs = kept;
        report.cleared_runs += 1;
    }
    for (key, mut runs) in copied.runs {
        target.runs.entry(key).or_default().append(&mut runs);
    }
    target.runs.retain(|_, runs| !runs.is_empty());
    authority.roots.retain(|_, root| !root.is_empty());
    authority.revision = authority.revision.saturating_add(1);
    Ok(report)
}

/// Whether two geometries describe the same material over the same length (independent of
/// time): the pairing criterion for a disappear + appear Move (see the design notes).
fn same_content(a: &ClipGeometry, b: &ClipGeometry) -> bool {
    use crate::host_value::compatible;
    a.source_id == b.source_id
        && compatible(a.source_start, b.source_start)
        && compatible(a.source_duration, b.source_duration)
        && compatible(a.rate, b.rate)
        && compatible(a.project_duration, b.project_duration)
        && a.reversed == b.reversed
}

/// Geometry facts of one frame; `complete` says whether it enumerated every object (see the
/// design notes).
#[derive(Clone, Debug, Default)]
pub struct GeometryFrame {
    pub clips: Vec<ClipGeometry>,
    pub complete: bool,
    /// Why this frame is incomplete (meaningful only when `complete == false`); the single
    /// landing place of that reason for diagnostics.
    pub incomplete_reason: Option<&'static str>,
}

impl GeometryFrame {
    pub fn new(clips: Vec<ClipGeometry>, complete: bool) -> Self {
        Self {
            clips,
            complete,
            incomplete_reason: None,
        }
    }

    /// Records why this frame is incomplete.
    pub fn with_reason(mut self, reason: &'static str) -> Self {
        if !self.complete {
            self.incomplete_reason = Some(reason);
        }
        self
    }

    /// Complete frame (the normal case when host manifest enumeration succeeds).
    pub fn complete(clips: Vec<ClipGeometry>) -> Self {
        Self {
            clips,
            complete: true,
            incomplete_reason: None,
        }
    }

    /// Incomplete frame: only add/update, never prune.
    pub fn partial(clips: Vec<ClipGeometry>) -> Self {
        Self {
            clips,
            complete: false,
            incomplete_reason: None,
        }
    }
}

/// Runtime geometry log: not saved, rebuildable from the host manifest; compares only "old log
/// to current facts".
#[derive(Clone, Debug, Default)]
pub struct GeometryJournal {
    entries: BTreeMap<GeometryKey, ClipGeometry>,
    epoch: u64,
    unknown_keys: BTreeSet<GeometryKey>,
}

impl GeometryJournal {
    pub fn entries(&self) -> &BTreeMap<GeometryKey, ClipGeometry> {
        &self.entries
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn unknown_keys(&self) -> &BTreeSet<GeometryKey> {
        &self.unknown_keys
    }

    /// Compares with this frame's geometry, producing Move / Stretch / Copy. It never prunes,
    /// pairs disappear + appear into a Move, and Copy requires the source still present (see the
    /// design notes).
    pub fn diff(&mut self, frame: &GeometryFrame) -> Vec<GeometryDelta> {
        self.epoch = self.epoch.saturating_add(1);
        let mut current = BTreeMap::<GeometryKey, (usize, &ClipGeometry)>::new();
        for (order, geometry) in frame.clips.iter().enumerate() {
            if geometry.key.is_empty() || !geometry.is_well_formed() {
                self.unknown_keys.insert(geometry.key.clone());
                continue;
            }
            current.insert(geometry.key.clone(), (order, geometry));
        }
        let mut deltas = Vec::new();
        // 1. Same key: classify normally (Move / Stretch / drop the rest).
        for (key, (order, geometry)) in &current {
            let Some(old) = self.entries.get(key) else {
                continue;
            };
            if let Some(mut delta) = GeometryDelta::from_geometry(old, geometry, *order as u64) {
                delta.priority = if old.root == geometry.root { 1 } else { 2 };
                deltas.push(delta);
            }
        }
        // 2. Disappear + appear: pair by content window.
        let vanished = self
            .entries
            .iter()
            .filter(|(key, _)| !current.contains_key(*key))
            .map(|(_, geometry)| geometry)
            .collect::<Vec<_>>();
        let appeared = current
            .iter()
            .filter(|(key, _)| !self.entries.contains_key(*key))
            .map(|(_, (order, geometry))| (*order, *geometry))
            .collect::<Vec<_>>();
        let mut consumed = BTreeSet::<usize>::new();
        let mut upgraded = BTreeSet::<GeometryKey>::new();
        let mut paired = BTreeSet::<GeometryKey>::new();
        let mut ambiguous = BTreeSet::<GeometryKey>::new();
        for (order, fresh) in &appeared {
            let candidates = vanished
                .iter()
                .enumerate()
                .filter(|(index, old)| !consumed.contains(index) && same_content(old, fresh))
                .map(|(index, _)| index)
                .collect::<Vec<_>>();
            // Several candidates: do not pair (better not to move than to misplace). It may still
            // be a move, so it must not also be treated as a copy in the same frame.
            if candidates.len() > 1 {
                ambiguous.insert(fresh.key.clone());
                continue;
            }
            let [index] = candidates.as_slice() else {
                continue;
            };
            let old = vanished[*index];
            consumed.insert(*index);
            paired.insert(fresh.key.clone());
            let moved = old.root != fresh.root
                || !crate::host_value::compatible(fresh.project_start, old.project_start);
            if moved {
                let window_old = GeometryWindow::new(old.project_start, old.project_duration);
                let window_new = GeometryWindow::new(fresh.project_start, fresh.project_duration);
                if window_old.is_valid() && window_new.is_valid() {
                    deltas.push(GeometryDelta {
                        key: fresh.key.clone(),
                        old_root: old.root.clone(),
                        new_root: fresh.root.clone(),
                        old: window_old,
                        new: window_new,
                        op: GeometryOp::Move {
                            old: window_old,
                            new: window_new,
                        },
                        priority: if old.root == fresh.root { 1 } else { 2 },
                        order: *order as u64,
                    });
                }
            } else {
                // Identity upgrade only (same position, same content): no delta, just swap the key.
                upgraded.insert(fresh.key.clone());
            }
        }
        // 3. Copy: the source must still be in the current frame.
        for (order, fresh) in &appeared {
            if upgraded.contains(&fresh.key)
                || paired.contains(&fresh.key)
                || ambiguous.contains(&fresh.key)
            {
                continue;
            }
            let sources = current
                .values()
                .filter(|(_, geometry)| geometry.key != fresh.key && same_content(geometry, fresh))
                .map(|(_, geometry)| *geometry)
                .collect::<Vec<_>>();
            let [source] = sources.as_slice() else {
                continue;
            };
            if crate::host_value::compatible(source.project_start, fresh.project_start) {
                continue;
            }
            deltas.push(GeometryDelta {
                key: fresh.key.clone(),
                old_root: source.root.clone(),
                new_root: fresh.root.clone(),
                old: GeometryWindow::new(source.project_start, source.project_duration),
                new: GeometryWindow::new(fresh.project_start, fresh.project_duration),
                op: GeometryOp::Copy {
                    source: GeometryWindow::new(source.project_start, source.project_duration),
                    target: GeometryWindow::new(fresh.project_start, fresh.project_duration),
                },
                priority: 0,
                order: *order as u64,
            });
        }
        deltas
    }

    /// Call only after a successful transaction: merges this frame into the log. A complete
    /// frame replaces it wholesale; an incomplete frame only unions (never drops a live clip).
    pub fn commit(&mut self, frame: &GeometryFrame, epoch: u64) {
        let mut next = if frame.complete {
            BTreeMap::new()
        } else {
            self.entries.clone()
        };
        for geometry in &frame.clips {
            if geometry.key.is_empty() || !geometry.is_well_formed() {
                continue;
            }
            let mut geometry = geometry.clone();
            geometry.last_seen_epoch = epoch;
            next.insert(geometry.key.clone(), geometry);
        }
        self.entries = next;
        self.epoch = epoch.max(self.epoch);
        self.unknown_keys.clear();
    }

    /// With lock off / transaction failure only the log is updated (I5).
    pub fn observe_only(&mut self, frame: &GeometryFrame) {
        let epoch = self.epoch.saturating_add(1);
        self.commit(frame, epoch);
    }
}

fn partition_run<'a>(
    run: &PlacedRun,
    deltas: &[&'a GeometryDelta],
) -> (Vec<(Option<&'a GeometryDelta>, PlacedRun)>, usize) {
    let mut out = Vec::new();
    if run.values.is_empty() {
        return (out, 0);
    }
    let spf = run.placement.seconds_per_frame;
    let mut groups: Vec<(Option<&GeometryDelta>, usize, usize)> = Vec::new();
    for index in 0..run.values.len() {
        let sec = run.placement.start_sec + index as f64 * spf;
        let selected = deltas
            .iter()
            .copied()
            .filter(|delta| delta.contains_old(sec))
            .max_by_key(|delta| delta.rank());
        match groups.last_mut() {
            Some((current, _, last)) if *current == selected && *last + 1 == index => {
                *last = index;
            }
            _ => groups.push((selected, index, index)),
        }
    }
    let mut split = 0usize;
    for (target, first, last) in groups {
        if first > 0 || last + 1 < run.values.len() {
            split += 1;
        }
        out.push((
            target,
            PlacedRun {
                id: run.id,
                seq: run.seq,
                values: run.values[first..=last].to_vec(),
                placement: RunPlacement {
                    start_sec: run.placement.start_sec + first as f64 * spf,
                    seconds_per_frame: spf,
                },
            },
        ));
    }
    (out, split)
}

fn transform_segment(
    segment: PlacedRun,
    delta: &GeometryDelta,
    seq_cursor: &mut u64,
) -> Option<PlacedRun> {
    if segment.values.is_empty() || !delta.old.is_valid() || !delta.new.is_valid() {
        return None;
    }
    let scale = delta.new.duration_sec / delta.old.duration_sec;
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let start = delta.new.start_sec + (segment.placement.start_sec - delta.old.start_sec) * scale;
    if !start.is_finite() || start < 0.0 {
        return None;
    }
    let seq = (*seq_cursor).max(1);
    *seq_cursor = seq.saturating_add(1);
    Some(PlacedRun {
        // id is diagnostic only; seq is the overwrite order.
        id: segment.id,
        seq,
        values: segment.values,
        placement: RunPlacement {
            start_sec: start,
            seconds_per_frame: segment.placement.seconds_per_frame * scale,
        },
    })
}

fn clear_run_window(run: PlacedRun, lo: f64, hi: f64, out: &mut Vec<PlacedRun>) {
    if run.values.is_empty() {
        return;
    }
    let run_lo = run.placement.start_sec;
    let run_hi = run.placement.span_end_sec(run.values.len());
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

/// Keeps seq "later writer wins" after a geometry move: the transaction caller allocates uniformly.
pub fn allocate_geometry_sequences(authority: &mut ParamAuthority, count: usize) {
    for _ in 0..count {
        authority.next_seq = authority.next_seq.saturating_add(1).max(1);
    }
}

#[cfg(test)]
mod tests;
