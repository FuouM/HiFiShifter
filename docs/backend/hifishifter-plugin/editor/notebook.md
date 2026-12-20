# notebook.rs

Source: `backend/hifishifter-plugin/src/editor/notebook.rs`

Plugin-side notebook persistence: note text plus attachment bytes.

## Why it must exist

The standalone App writes notes and attachments into the project file (`.hshp`). The plugin has no
project file, yet the Notebook panel is fully reachable and editable in the plugin; without writing
to disk "every sentence the user wrote and every image they pasted disappears after closing the
window". These commands previously all fell to `Command unavailable`, and the frontend swallowed the
failure (the `.catch(() => {})` of `NotebookPanel`), so the symptom was a panel that looks usable
but is actually empty.

## Where it is stored

`config_location::local_data_subdir("plugin-notebook")`: the same namespace as the plugin's own PCM
temp directory, not mixed with the standalone App's project files.

## A semantic difference that must be stated

This storage is process-level and global: all HiFiShifter instances on the machine share it. The
plugin cannot get the host project file path (no binding API), so it cannot attach notes to "a
project"; a directory per instance temporary id would change after every REAPER restart, which is
silent data loss and much worse than sharing one copy. Sharing is at least predictable: what was
written is still there next time.

## Format

`notes.md` holds the text and `assets.json` holds the `NotebookAssetMap` (with base64 bytes). Both
are read and written whole: notebook data is small (attachments have a 32 MB limit), and incremental
writing would only add corruption risk for no gain.

## `NotebookStore::notes`

It does not report an error: unreadable notes should not make the whole panel unopenable; an empty,
writable text is more useful than an internal error (the user can at least paste the content back).

## `prune_assets`

The persisted text is the reference. Prune is called before saving, so the text may not be fully
written yet; worse would be deleting other attachments with a text passed in by the caller. It
always reads the copy it stored: one source of truth, and a wrong deletion is irreversible.

## `render_export`

Embedding makes the export a single self-contained file, consistent with the project's own storage
model: content travels with the file, can be viewed wherever it is copied, and produces no side
directory (so there is no "save as must copy attachments" lifecycle).

## `export_with_dialog`

It is here and not in dispatch because the dialog needs an HWND, which only the UI thread holds,
while the dispatch of `commands.rs` runs on the actor thread. The logic proper (rewriting
references, fetching bytes) stays in this module; this function only asks the user for a path and
writes the file.

## `read_file_base64`

The security gate (extension whitelist, an unraisable limit, `is_file`) is in the kernel
`notebook_assets::read_image_file`, the single implementation shared by the App and the plugin.
Previously this side read with `std::fs::read` directly and had no whitelist: once the frontend was
injected it could read any file inside the DAW process (fixed on the App side but not followed on
the plugin side, exactly the drift of "one security check on each side"). The wrapper only maps
error codes to response JSON.

## `seal_notes_history`

`seal_project_notes_history` is how the standalone App closes its window that merges continuous
typing into one undo step. In the plugin it is a no-op: the notes are written in `session.project`
(`ProjectState`), which does not take part in the plugin undo stack (`session.history` records only
the timeline and parameters). With no merge window to close, it honestly reports success rather than
a "not supported" the user cannot understand.

## Helpers moved to the kernel

The extension to MIME mapping is in the kernel `notebook_assets::sanitize_asset_mime`: the plugin and
the App must give the same answer, and one copy on each side was the earlier source of disagreement.
The default file name sanitizer of the export and save-as dialogs is in
`notebook_assets::sanitize_export_file_name` (shared by App and plugin; previously each side held a
verbatim copy), and the `use` brings it back into this module's namespace.
