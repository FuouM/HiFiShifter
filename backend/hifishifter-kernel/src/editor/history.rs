//! Shared operations of the linear undo history; lazy state fill-in and redo-branch semantics
//! do not depend on the run mode.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/history.md
use crate::state::*;

/// Records the pre-operation state, truncates the redo branch and keeps the 100-step cap;
/// `notes` is only read when the old implementation needs it.
///
/// Returns how many records were evicted from the head (0 is the normal case); callers with
/// position-indexed side tables must shift their keys by that count.
pub fn checkpoint(
    h: &mut TimelineHistory,
    snapshot: &TimelineState,
    label: String,
    notes: impl FnMut() -> Option<String>,
) -> usize {
    checkpoint_with_source(h, snapshot, label, HistorySource::Human, None, notes)
}

/// Like `checkpoint`, but records who produced the new step and an optional
/// display detail (for example an MCP edit label) that is not a localization key.
pub fn checkpoint_with_source(
    h: &mut TimelineHistory,
    snapshot: &TimelineState,
    label: String,
    source: HistorySource,
    detail_label: Option<String>,
    mut notes: impl FnMut() -> Option<String>,
) -> usize {
    let now = now_unix_ms();
    if h.started_at_ms == 0 {
        h.started_at_ms = now;
    }
    let started_at_ms = h.started_at_ms;
    if h.records.is_empty() {
        // Initial row: the live state is state 0 (after open/new, before the first edit).
        h.records.push(HistoryRecord {
            label: None,
            at_ms: started_at_ms,
            state: Some(snapshot.clone()),
            notes_markdown: notes(),
            param_selection: None,
            source: HistorySource::Human,
            detail_label: None,
        });
        h.position = 0;
    } else {
        let position = h.position;
        // A new operation drops the branch after the current position (the old redo stack).
        h.records.truncate(position + 1);
        // The current record is a placeholder (None): fill it from the live timeline.
        // Notes: take the `notes_markdown` argument (the pre-edit text), do not rely on the
        // caller not having written the new value yet.
        // `param_selection` MUST be cleared: the slot is reused for a new step and the old
        // branch's selection snapshot does not belong to it.
        if let Some(current) = h.records.get_mut(position) {
            current.state = Some(snapshot.clone());
            if current.notes_markdown.is_none() {
                current.notes_markdown = notes();
            }
            current.param_selection = None;
        }
    }
    // Append this step: label/at describe the operation that follows; the snapshot is filled
    // at the next checkpoint or jump (when it is the live timeline itself).
    h.records.push(HistoryRecord {
        label: Some(label),
        at_ms: now,
        state: None,
        notes_markdown: None,
        param_selection: None,
        source,
        detail_label,
    });
    h.position = h.records.len() - 1;
    // Cap: drop the oldest states (the current position shifts left with them); count them
    // so callers can shift their side-table keys in step.
    let mut evicted = 0usize;
    while h.records.len() > MAX_UNDO_HISTORY + 1 {
        h.records.remove(0);
        h.position = h.position.saturating_sub(1);
        evicted += 1;
    }
    evicted
}

/// Pure-state part of a history jump; window, device and dirty side effects are done by
/// each host.
pub fn jump(
    h: &mut TimelineHistory,
    current: &TimelineState,
    target: usize,
    intent: HistoryJumpIntent,
    notes: Option<String>,
) -> Option<(TimelineState, Option<String>, Option<Vec<[f32; 2]>>)> {
    if target >= h.records.len() || target == h.position {
        return None;
    }
    let position = h.position;
    if let Some(record) = h.records.get_mut(position) {
        record.state = Some(current.clone());
        if record.notes_markdown.is_none() {
            record.notes_markdown = notes;
        }
    }
    let next = h.records.get(target)?.state.clone()?;
    h.position = target;
    let notes = h.records.get(target).and_then(|r| r.notes_markdown.clone());
    let selection = param_selection_restore_for(h, target, intent);
    Some((next, notes, selection))
}
