//! The single history of parameter edits (`ParamHistory`).
//!
//! Design notes: docs/backend/hifishifter-plugin/render/param_history.md

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crate::state_channel::EditState;

/// Capacity of the parameter history (on overflow the oldest step's snapshot becomes the baseline).
pub(crate) const PARAM_HISTORY_CAPACITY: usize = 100;

/// One history step: a host entry + the authoritative edit snapshot **after** it.
#[derive(Clone)]
pub(crate) struct ParamStep {
    pub snapshot: Arc<EditState>,
    pub label: String,
    pub host_entry: Option<i32>,
    /// Project-state anchor (`P_EXT:HiFiShifterUndoAnchor`) of the same host entry as
    /// `host_entry`. The index is only a seat: same index with a different anchor means the
    /// entry was replaced and the old snapshot must be dropped.
    pub host_anchor: Option<u64>,
    #[allow(dead_code)]
    pub gesture: u64,
    #[allow(dead_code)]
    pub local_position: Option<usize>,
}

/// Cursor reading: host index + stack depth + the current project state's anchor (the real
/// entry identity).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CursorReading {
    /// `Undo_GetCurEntry`: current undo entry index (decreases on undo).
    pub entry: i32,
    /// `Undo_GetNumEntries`: entry count of the undo stack (including the initial state).
    pub num_entries: i32,
    /// Current project state's `P_EXT:HiFiShifterUndoAnchor` value; `None` = unreadable.
    pub anchor: Option<u64>,
}

#[derive(Clone)]
pub(crate) struct UndoApply {
    pub cursor: CursorReading,
    pub snapshot: Arc<EditState>,
    pub label: String,
    /// Gesture number of the target step (`None` = baseline). Not the host entry: the host
    /// reuses indices, so deduplicating by entry would misjudge a new entry as already applied.
    pub target: Option<u64>,
}

/// Result of one `record` (callers log whether the anchor advanced).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecordOutcome {
    Annotated { advanced: bool },
    Recorded { advanced: bool },
}

impl RecordOutcome {
    pub(crate) fn advanced(self) -> bool {
        match self {
            Self::Annotated { advanced } | Self::Recorded { advanced } => advanced,
        }
    }

    pub(crate) fn annotated(self) -> bool {
        matches!(self, Self::Annotated { .. })
    }
}

#[derive(Clone)]
struct OpenGesture {
    id: u64,
    label: String,
    #[allow(dead_code)]
    pre: Arc<EditState>,
    post: Option<Arc<EditState>>,
    local_position: Option<usize>,
    autocommit: bool,
}

/// Bounded parameter history. A **pure data structure**: touches neither document nor host.
#[derive(Default, Clone)]
pub(crate) struct ParamHistory {
    steps: VecDeque<ParamStep>,
    /// State **before** the oldest record (what "undo the first step" returns to).
    baseline: Option<Arc<EditState>>,
    /// Authority captured **before** the latest block opened; the next `record` uses it.
    pre_block: Option<Arc<EditState>>,
    next_gesture: u64,
    open: Option<OpenGesture>,
    applied: Option<CursorReading>,
    /// Last **successfully** applied target (not re-applied; deduplicated by gesture number).
    last_target: Option<Option<u64>>,
    pending: Option<CursorReading>,
    unresolved: u64,
    local_snapshots: BTreeMap<usize, Arc<EditState>>,
    local_param_positions: BTreeSet<usize>,
}

impl ParamHistory {
    pub(crate) fn needs_baseline(&self) -> bool {
        self.baseline.is_none()
            && self.host_entry_count() == 0
            && self.pre_block.is_none()
            && self.open.is_none()
    }

    fn host_entry_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| step.host_entry.is_some())
            .count()
    }

    pub(crate) fn note_block_open(&mut self, pre: Arc<EditState>) {
        if self.pre_block.is_none() {
            self.pre_block = Some(pre);
        }
    }

    /// Records the snapshot after a host block closed.
    ///
    /// The previous step is not popped just because `host_entry >= cursor.entry`: with anchors
    /// every gesture has its own entry index. If the entry did not advance (the host filed
    /// nothing for this block), the step is **overwritten in place** and the caller logs a
    /// warning, instead of silently squeezing the history depth back to 1.
    pub(crate) fn record(
        &mut self,
        cursor: CursorReading,
        post: Arc<EditState>,
        label: &str,
    ) -> RecordOutcome {
        // 0) The host block already closed but the gesture is not yet closed by end_undo_group
        // (the close precedes the command ack): commit this gesture first, then take the
        // "annotate host entry" path below, or an empty step without host entry is recorded.
        if self.open.as_ref().is_some_and(|open| open.post.is_some()) {
            self.commit_open();
        }
        let previous_host_entry = self.steps.iter().rev().find_map(|s| s.host_entry);
        // The anchor is the only identity. If it is unreadable (write failed / old project /
        // P_EXT edited by the user), do not record a host entry, or the next observe would
        // revive it by "same index". The snapshot may stay as a local step without host entry.
        let Some(anchor) = cursor.anchor else {
            let merged = self.steps.back_mut().is_some_and(|last| {
                if last.host_entry.is_none() {
                    last.snapshot = post.clone();
                    if !label.is_empty() {
                        last.label = label.to_owned();
                    }
                    true
                } else {
                    false
                }
            });
            if !merged {
                self.next_gesture = self.next_gesture.saturating_add(1);
                self.steps.push_back(ParamStep {
                    snapshot: post,
                    label: label.to_owned(),
                    host_entry: None,
                    host_anchor: None,
                    gesture: self.next_gesture,
                    local_position: None,
                });
            }
            self.applied = Some(cursor);
            self.pending = None;
            return RecordOutcome::Recorded { advanced: false };
        };
        // 1) If the history ends with a gesture that has no host entry yet, this record is its.
        if self
            .steps
            .back()
            .is_some_and(|last| last.host_entry.is_none())
        {
            let Some(mut last) = self.steps.pop_back() else {
                return RecordOutcome::Recorded { advanced: false };
            };
            // The new entry took cursor.entry: it and the old entries after it (including the
            // truncated redo branch) no longer belong to this history. Same index and state
            // (host did not advance) is also a replace.
            while self
                .steps
                .back()
                .is_some_and(|step| step.host_entry.is_some_and(|entry| entry >= cursor.entry))
            {
                self.steps.pop_back();
            }
            last.host_entry = Some(cursor.entry);
            last.host_anchor = Some(anchor);
            last.snapshot = post;
            if !label.is_empty() {
                last.label = label.to_owned();
            }
            let gesture = last.gesture;
            self.steps.push_back(last);
            self.applied = Some(cursor);
            self.last_target = Some(Some(gesture));
            self.pending = None;
            let advanced = previous_host_entry.is_none_or(|previous| cursor.entry > previous);
            return RecordOutcome::Annotated { advanced };
        }
        // 2) The host wrote a new entry into an undone position: drop the old records after it.
        while self
            .steps
            .back()
            .is_some_and(|step| step.host_entry.is_some_and(|entry| entry > cursor.entry))
        {
            self.steps.pop_back();
        }
        // 3) Same index (host did not advance): **only an equal anchor is the same entry**; a
        // different anchor on the seat is another entry and the old snapshot must go.
        let mut same_seat = None;
        let mut stale_seat = false;
        if let Some(last) = self.steps.back_mut() {
            if last.host_entry == Some(cursor.entry) {
                if last.host_anchor == Some(anchor) {
                    last.snapshot = post.clone();
                    last.label = label.to_owned();
                    same_seat = Some(last.gesture);
                } else {
                    stale_seat = true;
                }
            }
        }
        if let Some(gesture) = same_seat {
            self.applied = Some(cursor);
            self.last_target = Some(Some(gesture));
            self.pending = None;
            return RecordOutcome::Recorded { advanced: false };
        }
        if stale_seat {
            self.steps.pop_back();
        }
        if self.host_entry_count() == 0 {
            self.baseline = self.pre_block.take();
        } else {
            self.pre_block = None;
        }
        self.next_gesture = self.next_gesture.saturating_add(1);
        let gesture = self.next_gesture;
        self.steps.push_back(ParamStep {
            snapshot: post,
            label: label.to_owned(),
            host_entry: Some(cursor.entry),
            host_anchor: Some(anchor),
            gesture,
            local_position: None,
        });
        while self.steps.len() > PARAM_HISTORY_CAPACITY {
            if let Some(dropped) = self.steps.pop_front() {
                self.baseline = Some(dropped.snapshot);
            }
        }
        self.applied = Some(cursor);
        self.last_target = Some(Some(gesture));
        self.pending = None;
        let advanced = previous_host_entry.is_none_or(|previous| cursor.entry > previous);
        RecordOutcome::Recorded { advanced }
    }

    /// Begins a parameter gesture (`checkpoint_authority_step_as` and `begin_undo_group`).
    pub(crate) fn begin_gesture(
        &mut self,
        label: &str,
        pre: Arc<EditState>,
        local_position: Option<usize>,
        autocommit: bool,
    ) -> u64 {
        if let Some(open) = self.open.as_mut() {
            if open.post.is_none() {
                open.pre = pre;
            }
            if local_position.is_some() {
                open.local_position = local_position;
            }
            return open.id;
        }
        self.next_gesture = self.next_gesture.saturating_add(1);
        let id = self.next_gesture;
        if self.baseline.is_none() && self.host_entry_count() == 0 {
            self.baseline = Some(pre.clone());
        }
        self.open = Some(OpenGesture {
            id,
            label: label.to_owned(),
            pre,
            post: None,
            local_position,
            autocommit,
        });
        id
    }

    /// Another write inside a gesture: updates the pending snapshot; an `autocommit` gesture
    /// commits here.
    pub(crate) fn note_write(&mut self, post: Arc<EditState>) {
        if let Some(open) = self.open.as_mut() {
            open.post = Some(post.clone());
            if open.autocommit {
                self.commit_open();
            }
            return;
        }
        // No explicit gesture: merge into the latest step, but only if it has **no host entry
        // yet** (later writes of the same command, e.g. several windows of one import).
        if let Some(last) = self.steps.back_mut() {
            if last.host_entry.is_none() {
                last.snapshot = post;
                return;
            }
        }
        // The previous step already has its host entry: this is a new step. Without an explicit
        // begin (e.g. a `checkpoint:false` continuation) it is treated as a single-command
        // gesture and `record` adds the entry after the host block closes (like autocommit).
        self.next_gesture = self.next_gesture.saturating_add(1);
        let gesture = self.next_gesture;
        let label = self
            .steps
            .back()
            .map(|step| step.label.clone())
            .unwrap_or_default();
        self.steps.push_back(ParamStep {
            snapshot: post,
            label,
            host_entry: None,
            host_anchor: None,
            gesture,
            local_position: None,
        });
        while self.steps.len() > PARAM_HISTORY_CAPACITY {
            if let Some(dropped) = self.steps.pop_front() {
                self.baseline = Some(dropped.snapshot);
            }
        }
    }

    pub(crate) fn end_gesture(&mut self) -> bool {
        if self.open.is_none() {
            return false;
        }
        self.commit_open();
        true
    }

    fn commit_open(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        let Some(post) = open.post else {
            // Empty gesture: no writes, so no Step and no host anchor.
            return;
        };
        if let Some(position) = open.local_position {
            self.local_param_positions.insert(position);
            self.local_snapshots.insert(position, post.clone());
        }
        self.steps.push_back(ParamStep {
            snapshot: post,
            label: open.label,
            host_entry: None,
            host_anchor: None,
            gesture: open.id,
            local_position: open.local_position,
        });
        while self.steps.len() > PARAM_HISTORY_CAPACITY {
            if let Some(dropped) = self.steps.pop_front() {
                self.baseline = Some(dropped.snapshot);
            }
        }
    }

    pub(crate) fn local_snapshot(&self, position: usize) -> Option<Arc<EditState>> {
        self.local_snapshots.get(&position).cloned()
    }

    pub(crate) fn set_local_snapshot(&mut self, position: usize, snapshot: Arc<EditState>) {
        self.local_snapshots.insert(position, snapshot);
    }

    pub(crate) fn shift_local_keys(&mut self, evicted: usize) {
        if evicted == 0 {
            return;
        }
        let previous = std::mem::take(&mut self.local_snapshots);
        for (index, value) in previous {
            if let Some(next) = index.checked_sub(evicted) {
                self.local_snapshots.insert(next, value);
            }
        }
        let positions = std::mem::take(&mut self.local_param_positions);
        for position in positions {
            if let Some(next) = position.checked_sub(evicted) {
                self.local_param_positions.insert(next);
            }
        }
    }

    pub(crate) fn prune_local_snapshots(&mut self, limit: usize) {
        while self.local_snapshots.len() > limit {
            let Some(oldest) = self.local_snapshots.keys().next().copied() else {
                break;
            };
            self.local_snapshots.remove(&oldest);
        }
        while self.local_param_positions.len() > limit {
            let Some(oldest) = self.local_param_positions.iter().next().copied() else {
                break;
            };
            self.local_param_positions.remove(&oldest);
        }
    }

    pub(crate) fn is_local_param_position(&self, position: usize) -> bool {
        self.local_param_positions.contains(&position)
    }

    /// Observes one host cursor reading. The index is only a seat; the anchor is the entry
    /// identity. Prunes (1) steps beyond `num_entries` (truncated by a new edit after an undo)
    /// and (2) steps whose seat now has a different anchor, together with their redo branch.
    pub(crate) fn observe(&mut self, cursor: CursorReading) {
        if self.applied == Some(cursor) {
            return;
        }
        if self.host_entry_count() == 0 && self.baseline.is_none() {
            self.applied = Some(cursor);
            return;
        }
        // 1) Host stack truncated by a new edit after an undo: steps with index >= num_entries
        // are no longer on the stack.
        while self.steps.back().is_some_and(|step| {
            step.host_entry
                .is_some_and(|entry| entry >= cursor.num_entries)
        }) {
            self.steps.pop_back();
        }
        // 2) The index is only a seat: a step on that seat is the same one only if the anchor
        // is equal.
        if let Some(position) = self
            .steps
            .iter()
            .position(|step| step.host_entry == Some(cursor.entry))
        {
            if self.steps[position].host_anchor.is_none()
                || self.steps[position].host_anchor != cursor.anchor
            {
                // Same index, different anchor: replaced by a new host edit; its redo branch is
                // truncated with the host stack.
                self.steps.truncate(position);
            }
        }
        self.pending = Some(cursor);
    }

    pub(crate) fn take_pending(&mut self) -> (Option<UndoApply>, bool) {
        let Some(cursor) = self.pending.take() else {
            return (None, false);
        };
        match self.resolve(&cursor) {
            Some((snapshot, label, target)) => {
                if self.last_target == Some(target) {
                    self.applied = Some(cursor);
                    return (None, false);
                }
                (
                    Some(UndoApply {
                        cursor,
                        snapshot,
                        label,
                        target,
                    }),
                    false,
                )
            }
            None => {
                self.unresolved = self.unresolved.saturating_add(1);
                self.applied = Some(cursor);
                (None, true)
            }
        }
    }

    /// Resolves a cursor reading to its snapshot. Only an anchor hit counts; **never fall back
    /// to `host_entry <= entry`** (the root cause of "old curve revived after an undo").
    /// An unreadable or mismatched anchor falls back to the baseline (fail closed).
    fn resolve(&self, cursor: &CursorReading) -> Option<(Arc<EditState>, String, Option<u64>)> {
        if let Some(anchor) = cursor.anchor {
            if let Some(found) = self.steps.iter().rev().find(|candidate| {
                candidate.host_anchor == Some(anchor)
                    && candidate
                        .host_entry
                        .is_some_and(|known| known <= cursor.entry)
            }) {
                return Some((
                    found.snapshot.clone(),
                    found.label.clone(),
                    Some(found.gesture),
                ));
            }
        }
        self.baseline
            .clone()
            .map(|snapshot| (snapshot, "baseline".to_owned(), None))
    }

    pub(crate) fn note_applied(&mut self, apply: &UndoApply) {
        self.applied = Some(apply.cursor);
        self.last_target = Some(apply.target);
    }

    pub(crate) fn requeue(&mut self, apply: &UndoApply) {
        if self.pending.is_none() {
            self.pending = Some(apply.cursor);
        }
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn unresolved(&self) -> u64 {
        self.unresolved
    }

    pub(crate) fn len(&self) -> usize {
        self.steps.len()
    }

    pub(crate) fn clear(&mut self) {
        self.steps.clear();
        self.baseline = None;
        self.pre_block = None;
        self.open = None;
        self.applied = None;
        self.last_target = None;
        self.pending = None;
        self.local_snapshots.clear();
        self.local_param_positions.clear();
    }
}

#[cfg(test)]
mod tests;
