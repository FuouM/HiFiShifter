# params.rs

Source: `backend/hifishifter-plugin/src/editor/session/params.rs`

Parameter-block editing commands of `EditorSession`: param block writes, GAME range restore, and the checkpoints and
restore of the parameter authority step. The commit transaction and authority semantics of parameter blocks are in
`docs/param-blocks.md`; the undo-panel operation names (`checkpoint_authority_step_as`) are also registered here. The
methods were moved mechanically from the giant `impl` block of `session.rs`; semantics are unchanged.

## `short_hash`

Truncates a 64-hex blake3 digest for logs. Two full digests side by side are 128 characters, which pushes the line out
of the log viewer's visible width, while the purpose of the reading is "are the two values equal": the first 16 hex
characters (64 bits) answer it.

## `EditorSession::checkpoint_authority_step`

History is a single book: `ParamHistory` (`param_history` on the document) holds both the snapshot of the host undo entry
and the snapshot of the local history position; the old `authority_history` and the two old side tables were deleted. The
operation name is fixed `param_curve`; use `checkpoint_authority_step_as` for an operation with its own name.

## `EditorSession::checkpoint_authority_step_as`

`checkpoint` is no longer a semantic boundary: writes inside a group no longer open a new step here. When a group
(`begin_undo_group`) is already open a write only updates that one gesture's snapshot; without a group an autocommit
gesture (single-command write) starts here.

## `EditorSession::begin_undo_group`

A repeated begin is **out of order**, not nesting: the frontend must pass the parent lease explicitly to fold nesting,
and the backend must not silently reuse the previous stroke's group state (that would merge two independent gestures into
one undo point). Any group may contain parameter writes (import, pitch conversion, block commands, ...), so group entry
uniformly starts a gesture: a group without parameter writes is dropped at end (an empty gesture produces no Step / host
entry).

## `EditorSession::history_position_is_param`

It is still needed because a host without a host undo stack (LocalHistory) goes through the local `TimelineHistory`, where
"restore only control data and do not write host geometry" is decided by exactly this bit. It was the only use of the old
bitmap and has been merged into the local book of `ParamHistory`.
