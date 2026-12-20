# paths.rs

Source: `backend/src-tauri/src/platform/paths.rs`

Directory layout of the mobile surface.

## Why `app_paths` is not reused

`app_paths` answers "where do **settings** go" (config / cache / logs), while this module
answers "where does the **user's material** go". On desktop both happen to land near the
same per-user application folder, so they are easily confused, yet their life cycles differ
completely: settings can be deleted, material cannot; the mobile sandbox also separates the
two into different system directories.

## Mobile storage model (design document 5.10)

Desktop **references** the user's files: projects store absolute paths and material stays
where it is. Mobile has no such option: the system picker returns a content URI /
security-scoped URL and the app cannot obtain a long-lived path. Mobile therefore always
**copies on import**: the bytes go into `media_dir` and the project references only the
copy inside the sandbox.

This difference is not an implementation detail; it changes the product semantics: the
mobile file browser is a **workspace browser** (it shows only material this app imported),
not a whole-device file browser.

## `media_root`

Returns `None` on desktop: desktop references the original files and has no workspace, and
inventing an empty directory would only confuse users ("why is there a new folder").

## `export_dir`

Why mobile cannot use `document_dir` directly: the only value of an export is that it
**leaves the app**. On Android `document_dir` is `getExternalFilesDir(DIRECTORY_DOCUMENTS)`,
that is `Android/data/<pkg>/files/Documents`. Since Android 11 the system Files app
**explicitly hides `Android/data`**, so exported audio does not exist in the user's eyes:
the export "succeeded" and nobody can open the file. That was the real cause of "export
audio does not work".

Therefore:

- **Android**: the native bridge supplies `Android/media/<pkg>/HiFiShifter`
  (`super::native::export_dir`). Same app, zero permissions, but **not hidden**: visible in
  the file manager and over MTP (USB to a computer).
- **iOS**: `document_dir` = `Documents/`; with `UIFileSharingEnabled` and
  `LSSupportsOpeningDocumentsInPlace` it appears directly under "Files > On My iPhone >
  HiFiShifter".
- When the native bridge is unavailable (rare devices without external storage / old
  builds) it falls back to `document_dir`: the file at least still exists and the in-app
  "save to another location" can still hand it over.

Desktop has no "default export directory": the user picks one in a dialog every time. The
subdirectory below the local data directory only gives fallback scenarios without a chosen
path (automatic backups, ...) a fixed landing spot.

## `projects_dir`

The project library landing spot (mobile).

Why a "library" instead of keeping SAF path picking: mobile "save" and "open" used to be
**asymmetric**. Save wrote to a fixed directory the user could not see, while open made the
user find a `.hshp` through SAF. "Where did my saved project go" and "which file should I
open" were both unanswerable. The library turns this into **one list**: save into the
library, look at the library when opening. SAF remains, but only for "import from
device..." (adopt an external `.hshp` into the library) and for "export / share".

Why under `export_dir`: that is the only app directory on mobile that is **visible to the
user** (see `export_dir`). Under `app_data_dir`, project files and exports would live in two
places, one of which nobody can open.

## `documents_dir`

The "documents directory the user can see".

Several default landing spots of the app (default output directory of export dialogs, the
start location of "save as") use `document_dir()`. On desktop that is the user's Documents
folder, which people use daily; on Android it is `Android/data/<pkg>/files/Documents`,
hidden by the system Files app since Android 11. The same call gives "the user can find
it" on one side and "the user cannot find it" on the other, and call sites cannot see the
difference. Mobile therefore points to `export_dir` (Android/media, visible). On desktop it
is still the system documents directory, with not a single byte of behaviour change.

## `ImportTarget`

Why two classes instead of one directory: the mobile file browser only browses `media/`
(see `media_root`). Mixing in project files, MIDI, ReaScript and the like would show a pile
of `.hshp` in the "media" panel and push real material to the back. With the split, "where
did the audio I imported on the phone go" has exactly one answer.

- `Media`: audio / video material, goes into the workspace (`media/`), visible in the file
  browser.
- `Document`: project / MIDI / text documents, go into `imports/`, not into the media panel.

## `import_root`

Returns `None` on desktop: desktop references the original file and an import creates no
copy (see the module header).

## `adopt_import`

Moves the file materialised by the picker into the workspace and returns the adopted path.

Why `rename` first: the native bridge materialises SAF `content://` into `cacheDir`, which
shares one file system with `app_data_dir`, so a successful `rename` means **zero copy**.
User material is often hundreds of MB, and a second copy would be slow and double the peak
disk usage. Only across file systems (extreme case) does it fall back to a copy.

Why keep the original name and add a sequence number on collisions: users recognise
material by file name. Hash names would be "safer" but make the file browser full of
`a3f9...wav`, which is not a usability trade-off but removes the feature. Collisions use
`name (2).ext`, matching system file manager convention. The cache copy is useless
afterwards; failing to delete it is not a failure (the system reclaims `cacheDir` sooner or
later).
