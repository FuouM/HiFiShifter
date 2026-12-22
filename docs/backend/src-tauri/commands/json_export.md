# json_export.rs

Source: `backend/src-tauri/src/commands/json_export.rs`

Generic "export JSON": native save dialog, file write, reveal in the file manager.

## `export_json_file`

The Tauri WebView (wry) intercepts page-initiated downloads by default, so the browser approach
(Blob + `<a download>`) **fails silently** inside the shell: clicking "Export" does nothing.
Every export that saves a file must use this module (layout and appearance theme each have one
call site; the theme export was previously missed and did not work at all).

## `export_json_file` (single command)

The work is business-agnostic (choose path, write bytes, reveal); only the title and default
file name vary. Duplicating it already cost once: the theme path was not moved along with the
layout path and broke on its own.

## `export_json_file` (sync)

The JSON is a few KB of plain text, so the dialog and the write both happen inside the sync
command (main thread). It is not worth splitting into two IPC steps, unlike the diagnostics
bundle, which picks a path first and then packs and runs benchmarks on the thread pool.
