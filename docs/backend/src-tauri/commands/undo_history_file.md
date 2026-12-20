# undo_history_file.rs

Source: `backend/src-tauri/src/commands/undo_history_file.rs`

Read/write of the `-UNDO` companion file that holds the undo history.

- Save: `<project file name with extension>-UNDO` (suffix always upper case, e.g.
  `1.hshp-UNDO`); written only when the "save undo history with the project" setting is on.
- Read: always attempted regardless of the setting; the suffix is case-insensitive
  (`-UNDO` / `-undo` / `-Undo` ...).
- Every failure is silent: an unreadable or unparsable file is treated as "no history" (the
  default state after opening a project) and never affects opening or saving the project.

Timestamps are Unix milliseconds (UTC) both in the file and in backend memory; only the frontend
formats them in the user's local time zone.

## `UNDO_FILE_VERSION`

v1 stored `param_selection` in beats (`[[startBeat, endBeat], ...]`); v2 stores frames
(`[[startFrame, frameCount], ...]`, see `ParamSelectionStep`). Reading v1 drops only the
selection annotation and keeps the other records (see `load_undo_history`): the whole history
is the user's asset ("how far can I undo"), and it should not be voided because one auxiliary
annotation changed unit.

## `save_undo_history`

The write is atomic: temp file, then replace, the same pattern as the other persistence paths
(`app_config.json`, capture companion files, host-link workspace). Writing the target directly
with `fs::write` would leave a half file if the process is killed; the name looks complete, the
read side would swallow it silently as "no history", and the user's undo asset would be lost
without any log.

The temp name must be unique per project: two projects with the same stem saved at the same time
must not share one `.tmp`, and `with_extension` must not be used because it would replace the dot
inside the project name (`foo.bar.hshp-UNDO` -> `foo.bar.tmp`). One process may also save two
projects concurrently (auto-save and manual save, two editor windows). Process id + target path
can still collide on a re-entry of the same command, so an in-process increasing sequence number
is added; the temp name keeps the full project name.

## `serialize_undo_history`

Lock scope: the old implementation held the global timeline lock across the whole deep copy of
the records (each record is a `TimelineState` snapshot, up to about 128 MB of memcpy). The
timeline lock is the serialization point of every command and the 30 Hz UI polling, so
everything froze during a save. Now it is two-phase: first take the live snapshot of the
"current position" under the timeline + history locks (so snapshot and `position` are paired
atomically), then copy the other records holding only the history lock; if `position` changed in
between (concurrent undo/redo, rare) the whole round is retried. Lock order is unchanged
(timeline -> history), so no history -> timeline deadlock risk is introduced.

Each record is serialized once: the old version made three passes per record (`to_value` to
build the tree, `to_string` to measure the size, and a final whole-file `to_vec`). Now the
serialized bytes of every record are kept and the final file is assembled from a header plus the
bytes, which saves the last whole-file re-serialization (pure wasted CPU and double memory at the
128 MB cap). Record content still goes through `to_value`, so floats normalized through `Number`
match old files byte for byte.

## `load_undo_history`

`project_file_version` is the project file's real version. The embedded history snapshots are
from save time, and their version migration (e.g. the v4 -> v5 fake-stereo fold) must run by the
project's own version. If everything were finalized by the current version, records restored from
a v4 project would skip the migration, the first undo would write the unfolded take back to the
timeline, and a later save would make it permanent as a "user explicit decision".

Every snapshot goes through the same deserialize finalize as "open project": in the on-disk form
the media fields of a `Clip` are only an in-memory projection of the active take
(`skip_serializing`, not written). Without the finalize step a restored Clip would have timing
but no audio; that was the root cause of "undo after reading -UNDO empties the Clip audio".
