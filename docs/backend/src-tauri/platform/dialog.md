# dialog.rs

Source: `backend/src-tauri/src/platform/dialog.rs`

File dialog facade.

## The concrete problem

`rfd` 0.17 **does not compile on mobile targets**: its backends are only gtk3 / linux /
macos / wasm / win32, with no android/ios implementation. An Android target build would
therefore blow up at link time, and the error points at a crate unrelated to this project.
This is not a "missing feature at run time" but a **package that cannot be built at all**.

`rfd` was therefore moved from the global dependencies to
`[target.'cfg(not(any(android, ios)))'.dependencies]` and all call sites go through this
facade. The desktop branch forwards **byte for byte** (the same `rfd::FileDialog`, the
same method calls), so the behaviour difference on desktop is zero.

## Mobile: system picker + copy on import

Mobile has no `rfd` but has system pickers (SAF / UIDocumentPicker), launched by the native
bridge of `super::native`. The only semantic difference: **the system picker returns a
`content://` URI, not a path**. The rest of the app works with paths (import, project,
waveform cache, encoders), so the result is materialised once at the boundary:

- **Open** (import media, open project, import MIDI, ...): the native bridge copies the URI
  into `cacheDir`, and this module adopts the result into the workspace
  (`super::paths::adopt_import`, one `rename` on the same file system). Downstream gets a
  **stable, long-lived** path.
- **Save** (export audio, save as, ...): returns a fixed path under `export_dir`. Mobile has
  no "arbitrary writable tree" and navigating the file system on a sandbox path is
  meaningless; handing a file to another app goes through "save to another location /
  share" (`save_output_to_location`).
- **Pick folder**: returns `export_dir` (export target) or the workspace root (file browser
  start).

So mobile never reaches the path of "show a dialog that does not exist".

## `FileDialog`

Fields are stored here instead of holding an `rfd::FileDialog`, because `rfd::FileDialog`
does not exist on mobile. With flattened fields the type can be constructed on every target
and the desktop branch merely "replays" it into an `rfd::FileDialog` inside `pick_*`.

## `FileDialog::save_file` (mobile)

Mobile has no "arbitrary writable directory" but **must** have a landing spot the user can
find and the app can write. `export_dir` is that spot (on Android
`Android/media/<pkg>/HiFiShifter`, visible in the file manager).

## `FileDialog::pick_mobile`

If no workspace exists (should not happen on mobile) the temporary cache path is returned,
so at least this session works; better than returning nothing. A failure of a single file
must not take down the rest of the batch (users select a dozen tracks at once).

## `default_export_path`

Why a default landing spot instead of letting the user choose: mobile has no freely
writable tree, and navigating the file system on a sandbox path is meaningless. Output
always goes into `super::paths::export_dir` and the UI tells the user where to look (and
about "save to another location").

## `save_output_to_location`

Hands a finished output to the location the user picked (mobile: SAF create document).

Why write first and copy after: all exports/saves of this app write by path (`std::fs`,
encoders, zip) and cannot write `content://` directly. Doing it the other way round needs
one file-to-file copy, and the copy happens **after the export succeeded**, so there is
never "the user picked a place, the export failed, and an empty file is left there". On
desktop it returns `Ok(None)`: desktop already has a save dialog.

## `mime_type_for`

Guesses the MIME type from the extension; SAF uses it for the suffix hint of the target
document. Only a few kinds are covered because it is a **hint**, not validation: a wrong
guess only costs the system picker a default suffix and the export itself does not depend
on it. Audio / MIDI / project / JSON covers all outputs of the app. The same table also
decides which files are selectable in the system picker (see `platform::mime`); keeping a
copy for export and one for import means one side would eventually miss a format.
