# project.rs

Source: `backend/src-tauri/src/commands/project.rs`

Project lifecycle commands: new / open / save / save-as, archive (zip) export, auto-backup,
the mobile project library, notebook and project-level settings. This page holds the
rationale that used to live in the source comments.

## `write_tmp_file_fsynced`

The function writes a temp file and flushes it to disk; the caller does the rename (some
callers rotate `.old` first). `sync_all` is required because a rename is only a metadata
operation: renaming before the data reaches the disk can leave an empty (or truncated) new
file after a power loss. The project file is the user's only asset, and the `.old` rollback
only triggers when the target does not exist (see `restore_rotated_project_backup`), so an
empty file is outside its recovery range. This is the same discipline as `write_bytes_atomic`
(`workspace.rs`) in the host-link workspace.

## `pinned_stretch_settings`

On save, the currently effective stretch settings are pinned to concrete values.

Why pin on save: these two fields used to be "override value; None = inherit the global".
The project therefore did not carry its render basis at all: on another machine, or with
another person's global defaults, the same project sounded and rendered differently. A
project must carry its own decision.

Why the runtime meaning "None reads the global" is not changed as well: old files and
never-saved new projects still hold None, and falling back to the global at read time is
existing behavior; changing it needs a project-file version migration. This change only
guarantees that any save writes concrete values, so a saved project is self-consistent from
then on and historical files stay as they are.

## `adopt_unsaved_media`

Moves imported media of an "unsaved session" into the project media directory and rewrites
the absolute paths in the timeline.

- It must run before the snapshot is built. `prepare_source_paths_for_save` computes
  `source_path_relative` from `take.source_path`. If the path is not corrected first, the
  project stores a relative path that points into the temporary session directory (or an
  absolute path of one machine); the file is missing on the next open, by which time the user
  has already deleted the original session.
- `apply_to_clip` is still needed after rewriting the take. The media fields on `Clip` are an
  in-memory projection of the active take, and the first step of the save path is
  `sync_clip_takes_from_flat()` (projection -> take). Changing only the take and not the
  projection makes that sync write the old path back.
- Failures are only logged: if the media could not be moved, the project can still be saved
  (the path stays in the session directory and the file still exists), and refusing to save a
  project because one audio file could not be moved is unacceptable.

## `save_project_to_path_inner`: snapshot baseline

The snapshot baseline (timeline version + content fingerprint) is taken before the snapshot.
Serialization + fsync + rename can take seconds; edits made in that window (timeline points,
notebook, project metadata) set dirty again, and they are not in the written file. This is
the same rule as `link_bridge::submit`: dirty may only be cleared when what was written is
what is current. Otherwise the "unsaved changes" prompt on window close is silently swallowed
and the edits are lost when the process exits. With the baseline taken before the snapshot,
an edit that slips in between baseline and snapshot leaves dirty set for one more round
(saving again clears it) rather than clearing it wrongly. name/path do not count in the
fingerprint, because saving is what changes them (see `project_content_fingerprint`).

## `switch_safety_invalidate_clip_caches`

Why it must be called for clips of the old project: these caches are keyed by clip_id only
(render parameters go into the hash, but the map key does not contain project identity), and
an entry is removed only when an invalidation request for that clip_id arrives. After a
project switch the old clip_ids never appear again, so their rendered PCM / formant results
would only be evicted passively by LRU or byte-budget pressure; for long material a
whole-clip render PCM can be hundreds of MB. In `open_project` the invalidation is therefore
applied to the old timeline (`state.timeline`), not to the incoming `pf.timeline`:
invalidating the new project's ids is a no-op (the new clips are not rendered yet).

Why not "clear everything" instead: the semantics of `pending_rendered_keys` require removal
on demand. A blanket clear would make the transport layer treat already-rendered clips as
unrendered and freeze them again (see the doc comment of
`synth_clip_cache::invalidate_clip_all_caches`). Reusing the existing per-clip path both
cleans up completely and keeps the padding semantics intact.

## `open_project`: background channel scan

The scan folds Takes that have no authoritative verdict to mono. It runs in the background
rather than synchronously in `finalize_timeline_for_session`, because a synchronous full
decode would freeze a large project for minutes on open, and any read failure (missing file,
unmounted network drive) would be missed permanently since the project is saved as v5
right afterwards. The background pre-render is requested after the scan completes: folding
invalidates render caches, so the reverse order would waste every result rendered first.

## `save_project`: mobile project library

On mobile, "save" and "open" used to be asymmetric: save wrote to a fixed directory, while
open made the user find a `.hshp` through SAF. The user cannot see that fixed directory, so
neither "where did my project go" nor "which file should I open" could be answered. Now save
goes into the library and open lists the library; SAF remains only for "import from
device..." and "export / share".

## `project_library_entries`

The entries are built without parsing project contents: unpacking 20 MessagePack projects of
a few MB each takes 1-2 seconds, while the list only needs name / time / size. The name comes
from the file name and the time from mtime, so all three fields come from directory metadata
and 20 projects are listed in under 200 ms.
