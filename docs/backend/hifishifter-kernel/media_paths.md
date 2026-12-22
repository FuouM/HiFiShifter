# media_paths.rs

Source: `backend/hifishifter-kernel/src/media_paths.rs`

Landing spot for imported media: the project media directory or the unsaved-session directory.

## Why media no longer goes into the settings directory

The historical implementation wrote drag-and-drop imports to
`<settings dir>/imported_media/import_<uuid>.wav`. Three consequences:

1. Hundreds of MB of audio sat in the settings directory. Backing up or syncing settings
   carried the media along, although "settings" should be something one can delete and redo
   at will.
2. After a project was moved (copied to another machine, sent to someone), the media stayed
   pinned in the original machine's settings directory: the project looked self-contained but
   lost files on another machine.
3. Nobody could tell which file in `imported_media` was still useful: it belonged to no project.

## The rules

There are two rules, each stated in one sentence:

| Situation | Landing spot |
| --- | --- |
| Project saved | `<project dir>/<project file stem>_media/` |
| Project unsaved | `<local data root>/unsaved/<session id>/` |

When the project is saved, the files of the unsaved session are moved into the project media
directory and the paths in the timeline are rewritten (see
`crate::commands::project::save_project_to_path_inner`). So "the project plus its `_media`
directory" is a unit that can be copied away as a whole.

## Why the disk file name is still import_<uuid>

Two imported files may share a name (`01.wav` from two directories); writing by original name
would overwrite. A UUID never overwrites, while the clip's display name stays the original
file name the user sees (see `display_name` in `import_audio_bytes`).

## `UNSAVED_SESSION_TTL`

Why 7 days rather than "clear on start": a user may import today and save the project only
tomorrow, or keep the app open for days. 7 days covers a normal editing rhythm and still
guarantees that crashed or forgotten sessions do not occupy disk forever.

## `rebase_path`

The prefix is compared case-insensitively (Windows only) because absolute paths stored in a
project may come from hand typing or from another machine's normalization, with case that
differs from the real disk; the Windows filesystem does not distinguish it either.

## `move_directory`

Why file by file rather than one rename: the target is `<project>_media`, which may already
exist (the user saved once before and imported media), so a whole-directory rename would
fail. On a name clash a `-1` / `-2` suffix is added. Disk names are UUIDs, so a clash can only
come from a file the user placed by hand, and overwriting that is unacceptable.

## `prune_unsaved_sessions`

Why the directory's modification time: the files in a session directory are written by us and
the directory mtime updates with every import, which equals the "last used time". Failures per
directory must be rate limited: one sweep walks the whole unsaved-session directory, and a
permission or in-use problem would make every entry fail, so per-entry WARN lines would print
dozens of lines per sweep.

## `last_used_at`

The directory's own mtime only reflects "directory entries changed", while an import may well
overwrite existing files without changing any entry. The newest file's time is the accurate
moment of the last import. An empty directory falls back to its own time, the only information
it has.
