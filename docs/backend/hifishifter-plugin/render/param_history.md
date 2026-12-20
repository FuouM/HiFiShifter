# param_history.rs

Source: `backend/hifishifter-plugin/src/render/param_history.rs`

The **single** history of parameter edits: `ParamHistory` (WP-3 / WP-4).

## What it unifies

It carries two things that used to be split:

1. the mapping from the host undo cursor to the authoritative parameter snapshot (the old
   `undo_journal`);
2. the mapping from the history position of a parameter gesture to the authoritative snapshot
   (the old `authority_history` / `block_edit_history`).

When two ledgers each recorded half, which of them an undo button belonged to could only be
guessed from another bitmap: the same button position might be undone by the host or by the
plugin, and the history indices of the two sides did not correspond. Now there is one ledger:
in host mode entries are resolved by `host_entry`, without a host by local history position.

## Why the cursor carries an anchor

The host undo stack is truncated at the rewind point: after the user undoes to k and edits
again, the new entry **occupies** k+1. Looking only at the index would treat the new entry as
the old one and "revive" a curve that has already been undone. The index is only a seat; the
real identity is a token that every parameter gesture writes into project state
(`P_EXT:HiFiShifterUndoAnchor`): a different anchor on the same seat means that entry has been
replaced by a new host edit. (REAPER 7.85 has no usable per-entry state readout; the old
implementation treated the state as an alias of the index.)

## Gesture lifecycle

`begin_gesture` records `pre` (the authority before writing). Multi-part writes only call
`note_write`, which updates the same pending snapshot; `end_gesture` pushes the step into the
history. When `autocommit` is true in `begin_gesture` (single-command writes with
checkpoint=true), the first `note_write` commits.

## `ParamStep::host_anchor`

REAPER truncates at the rewind point: after undoing to k and editing again, the new entry takes
k+1. Same index with a different anchor means the seat now holds another entry, so the old
snapshot must be dropped. This is why the index cannot serve as identity.

## `UndoApply::target`

Why the gesture number and not the entry: indices are reused by the host, so deduplicating by
entry would sooner or later misjudge a new entry as "the one applied last time". The gesture
number is monotonic only within our own history and is unaffected by host reuse.

## `ParamHistory::record`

Difference from the old `undo_journal`: the previous step is no longer popped just because
`host_entry >= cursor.entry`. Once anchors work, every gesture has its own entry index. If the
entry did not advance, the host filed nothing for this block; the step is then **overwritten in
place** and the caller logs a warning, instead of silently squeezing the history depth back to 1.

Numbered branches inside `record`:

0. The host block already closed but the gesture is not yet closed by `end_undo_group` (the
   close precedes the command acknowledgement): commit this gesture first, then take the
   "annotate host entry" path, otherwise an empty step without a host entry would be recorded.
1. If the history ends with a gesture that has no host entry yet, this record belongs to it.
2. The host wrote a new entry into an undone position: drop the old records after it.
3. Same index (host did not advance): only an equal anchor counts as the same entry, since the
   index is only a seat.

If the anchor is unreadable (write failed, old project, or the user edited `P_EXT`), the step
must not be recorded as a host entry, or the next `observe` would revive it by "same index".
The snapshot may stay as a local step without a host entry.

## `ParamHistory::observe`

There is only one criterion: the index is a seat and the anchor is the entry identity. Two
prunings follow from it:

1. steps beyond `num_entries` are no longer on the host stack (truncated by a new edit after a
   rewind);
2. a different anchor on the same seat means that slot holds another entry now; it and its redo
   branch are dropped together.

## `ParamHistory::resolve`

Only an anchor hit counts. **Never fall back to `host_entry <= entry`**: that was the root cause
of "after an undo, a host edit reuses the index and the old curve revives". An unreadable or
mismatched anchor returns to the baseline (fail closed): at worst one undo does nothing, but the
old snapshot is never reinstalled.
