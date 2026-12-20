# dialogs.rs

Source: `backend/src-tauri/src/commands/dialogs.rs`

File dialog command implementations (wrappers in `dialogs_commands.rs`).

## `FileDialog` facade

`rfd` does **not compile** on mobile targets (its backends are only gtk3/linux/macos/wasm/win32),
so it moved from the global dependencies into a desktop-only target section. Every call site in
this file goes through the convergence-layer facade: the desktop branch is a byte-for-byte `rfd`
forward, the mobile branch is the system picker (SAF) plus copy-on-import (see the facade's module
docs).

## Return shapes

The frontend `services/api/*` parses `{ok, canceled, path|paths}`. An extra field is fine (the
frontend ignores unknown fields), but a missing one would make "user canceled" look like a
failure and show a red bar. The JSON of both targets is therefore byte-identical to the
pre-refactor output.

## Command wrappers (`dialogs_commands.rs`)

System file dialogs are **blocking** calls: they run their own modal message loop until the user
finishes. Sync commands run inline on the WebView IPC thread, which is the UI main thread on
Windows and on Android even the **same thread** (the WebView JS thread is the main thread). The
latter is fatal: the system picker's callback must return to the main thread, which is stuck
waiting, causing a permanent deadlock (observed in a community fork). With async plus the blocking
pool the main thread stays responsive, and desktop behaviour is unchanged: the dialog is still
modal but no longer blocks the remaining IPC.

`save_project` has done this for many versions already (its no-path branch also shows an rfd
dialog inside `spawn_blocking`); this group just completes the same verified path. The "save to"
handoff dialog is a blocking call too, hence async + `spawn_blocking` as well.

## `pick_output_path`

Desktop `save_file` shows the `rfd` save box; on mobile the same call returns a fixed path under
`crate::platform::paths::export_dir` (a directory the user can find in the file manager). The
facade absorbs the difference, so no branch is needed here.

## `pick_directory`

On mobile, "choose a directory" in the system picker means SAF's tree picker (Android) or a
security-scoped URL (iOS), after which files still have to be materialized one by one. But the
app's mobile media **already lives in the workspace** (copy-on-import), so "pick a directory"
really answers "where should the file browser start", which is the workspace root.

## `pick_files_bytes`

The WebView `<input type="file">` does nothing on Android: wry 0.57's `RustWebChromeClient` does
not implement `onShowFileChooser`. The app has three "pick a small file and read it into memory"
entries (import appearance theme, import layout, insert an image into the notebook) that need
bytes rather than paths. Desktop keeps using the native `<input>` (zero IPC, zero copy); mobile
uses this command.

Why the size is limited: the shape is "the whole file as one base64 string in one IPC call", which
only suits documents and images of a few MB. Picking a 200 MB WAV by mistake must produce a clear
error instead of letting the WebView run out of memory on a 270 MB string.

## `save_output_to_location`

Export is a **long operation**: both success and failure persist to disk first; putting "choose
location" in the middle of export would leave an empty file on failure. A separate command lets
the UI ask "where to save" after the export succeeded; on desktop it returns
`ok: true, skipped: true` since desktop already has a save dialog.
