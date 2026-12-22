# history.rs

Source: `backend/hifishifter-kernel/src/editor/history.rs`

Shared operations of the linear undo history. Lazy state fill-in and redo-branch semantics do
not change with the run mode.

## `checkpoint`

Return value: how many records were evicted from the **head** in this call. Callers may keep
side tables indexed by position (the plugin's `authority_history` / `block_edit_history` are
such tables). An eviction shifts **all** positions left by one, and `position` itself shifts
left as well. When both shift together nothing looks changed, so the keys of those tables are
all misaligned from then on: undoing step N would read the snapshot of step N-E.

Reporting the eviction count is the only way for callers to shift their keys along. **0 is the
normal case** (nothing is evicted below the cap), so callers usually do nothing.

Why the loop counts evictions: `position` and the side-table keys must shift **in step**,
otherwise "undo step N" reads the snapshot of step N-E. Before the count existed, no caller
could know how many records were evicted.

Notes and selection of the abandoned step: the state being left has the notes content that
the operation is about to change. The `notes_markdown` argument is taken explicitly (the notes
edit path passes the pre-edit text) instead of relying on the caller not having written the
new value yet; if a refactor broke that timing, undo would silently lose content.

`param_selection` must be cleared: reusing the position means a **new** step goes there, and
the selection snapshot of the old branch does not belong to it. Keeping it would make undo of
this step jump the selection onto a branch that was already discarded.
