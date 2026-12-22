# component_state/tests.rs

Source: `backend/hifishifter-plugin-core/src/component_state/tests.rs`

## `a_pre_reset_container_is_rejected_instead_of_losing_the_edits`

A payload written by a pre-reset build must be rejected explicitly, not read as "no edits".

Why this replaces the old v1 compatibility test: the format was reset (see
`component_state.md`), and v1 (without the `capture_edits` segment) no longer exists. Keeping
a branch that judges by the remaining length would only misread truncation as "this instance
has no Capture edits", which is silent data loss.

## `a_legacy_blob_is_read_as_a_bare_edit_state`

The legacy format must remain readable: projects users already saved contain bare `EditState`
bytes.

This is the most important test in the file. Failing to read means losing the user's existing
edits, and that byte block sits on disk in the host project and cannot be changed back.
