# notebook.rs

Source: `backend/src-tauri/src/commands/notebook.rs`

Notebook backend: attachment registry, clipboard payload staging, document export. The frontend
only does presentation and interaction; every action that touches disk or the system clipboard
converges here.

- **Attachments** (images / clipboard payloads): bytes are **embedded as base64 in the project
  file**, with no side directory (see the module comment of `hifishifter_kernel::notebook_assets`).
- **Clipboard payload staging**: the raw bytes of the `application/x-hifishifter-object` slot are
  taken out unchanged and handed to the frontend to keep; on restore the same bytes are written
  back unchanged. **No re-serialisation at all**: the payload is MessagePack and re-encoding would
  drift between versions, so only the original bytes make "stage then restore" lossless.
- **Export**: `hifi-asset://` references in the body are rewritten into embedded data URIs before
  writing; the export is a single self-contained file.

## Stable error codes

The `error` field returned to the frontend always carries a **stable error code**, used by the
frontend for i18n mapping and precise branching (for example the "too-large" classification of
`notebook_file_too_large`). Errors with context use the `code:detail` form (the frontend matches on
the `code` prefix; the part after the colon is human-readable detail):

- `notebook_bad_base64`: attachment/payload is not valid base64 (detail: decoder error)
- `notebook_not_a_file`: the read target is not a regular file (detail: path)
- `notebook_file_too_large`: dropped file exceeds the size cap (extra `byteLen` field)
- `notebook_unsupported_image_ext`: dropped file extension not in the image allow-list (detail:
  extension)
- `notebook_asset_too_large`: attachment exceeds the size cap after decoding (extra `byteLen` field)
- `notebook_export_mkdir_failed`: creating the export directory failed (detail: IO error)
- `notebook_read_task_failed`: the read task itself failed (detail: join error)

Also `notebook_asset_not_found` / `notebook_asset_empty` / `notebook_export_extension_mismatch`
(returned as is, no detail) and `notebook_asset_id_*` (see `notebook_assets::sanitize_asset_id`).

## `MAX_ASSET_BYTES`

Attachments are embedded in the project file as base64. One oversized attachment would blow up the
in-memory project, the bytes written on every save, and the clone cost of undo/backup at once, and
there is no way to slim it down afterwards (attachments only grow within a session). The cap must
reject before writing.

## `MAX_ASSET_BASE64_LEN`

Check the length before decoding: decoding immediately allocates 3/4 of the input length, so a
1 GiB `data_base64` would first eat 750 MiB of memory and only then be rejected by the byte cap.
The gate has to sit before the allocation.

## `read_file_base64`

This is an IPC-reachable disk-read channel, so three server-side guards are all required:

1. **Extension allow-list** (`READABLE_IMAGE_EXTS`); without it this is an arbitrary file read.
2. **Non-negotiable size cap**: effective cap = min(caller value or default,
   `READ_FILE_MAX_BYTES`); a caller passing a bigger value cannot raise it.
3. **Blocking pool**: file read plus base64 encoding can reach tens of MB, so the wrapper command
   runs it in `spawn_blocking` (see `notebook_read_file_base64` in the command wrappers).

The allow-list and the hard cap live in the kernel `notebook_assets::read_image_file` (the single
implementation shared by the app and the plugin); the wrapper here only maps error codes into
response JSON.

## `remove_asset` / `prepare_assets_for_save`

Marking an attachment for cleanup only sets a flag and never deletes bytes: undo/redo may restore
the reference, so the real cleanup happens at save time (`prune_assets`), consistent with the
"attachments only grow within a session" convention. With embedded storage, save-time tidying has
a single job: drop entries that are no longer referenced so the project file does not grow forever;
bytes travel with the project file, so there is no directory to bind and nothing to mirror into
backups.

## `read_clipboard_payload`

`read_system_clipboard_object` can only read UTF-8, while timeline clips are MessagePack, so the
notebook previously could not see that the clipboard held any data.

## `write_clipboard_payload`

`write_system_clipboard_object` only writes UTF-8 strings and cannot carry MessagePack clips. This
uses the byte channel and refreshes the clipboard cache at the same time, so the fast path of
`clipboard_kind` reflects the new content immediately (otherwise the timeline's "pasteable" hint
would lag until the next real read).

## `export_document` / `save_asset_as`

The export is a **single self-contained file** (images embedded as data URIs) with no side
directory, consistent with the project's storage model: content travels with the file and can be
viewed wherever it is copied. The mime stored in the project file may be any value written by an
old version, so it is filtered with the same sanitizer before export; otherwise
`data:{mime};base64,...` could turn an image reference into an executable document.

"Save attachment as" was the only save dialog that set just a file name and therefore allowed any
extension (the same gap as on the plugin side); it now has a type filter whose name is derived from
the asset extension.
