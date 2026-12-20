# timeline.rs

Source: `backend/src-tauri/src/commands/timeline.rs`

Timeline command implementations: audio/media import, track and clip editing, takes, ripple
editing, Tempo Map and source-file relinking. This page holds the rationale that used to live in
the source comments.

## `import_target_dir`

Where imported media lands: the project media directory when the project is saved
(`<project dir>/<project name>_media/`), otherwise the unsaved session directory
(`<local root>/unsaved/<session>/`); see `hifishifter_kernel::media_paths`.

Why not a temp directory: a drag-drop import goes through `import_audio_bytes`. The browser only
supplies a byte stream, so the file written to disk is the ONLY copy of that clip.
`%TEMP%/hifishifter/` is cleaned on every start, which would make "import -> save project ->
restart" lose the media with no way to recover the source file.

Why not the settings directory any more: the old implementation wrote files into
`<settings dir>/imported_media/`. That left hundreds of MB of audio in the settings directory, and
after a project was moved the media stayed pinned to the original machine.

## `import_file_extension`

The extension used for drag-drop import files (alphanumeric only, at most 8 characters).

Why it must be locked down: `file_name` comes from the renderer process, and the command writes the
bytes to `<config>/imported_media/import_<uuid>.<ext>`, a location with a predictable path. Using
the extension as given would offer a channel for "write arbitrary content as an arbitrary
executable file" (`.bat` / `.exe` / `.lnk` ...). The app also has a command that opens a path with
the default program, and the two chained together are code execution. Dangerous extensions are
always downgraded to `bin`. Decoding probes the CONTENT (`try_read_audio_header_only` uses the
symphonia probe), so it does not depend on the extension.
