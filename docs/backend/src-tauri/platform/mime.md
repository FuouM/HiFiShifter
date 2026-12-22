# mime.rs

Source: `backend/src-tauri/src/platform/mime.rs`

Extension to MIME type mapping.

## Why this module exists

SAF's `Intent.EXTRA_MIME_TYPES` accepts only **MIME types** (`audio/x-wav`), while callers
only hold extensions (`wav`). Putting an extension directly into that extra makes
DocumentsUI believe "no file matches": the picker opens as usual but **every file is greyed
out and cannot be tapped**, without any hint. The user sees "import audio does nothing".
This was the real cause of the whole mobile import chain failing (confirmed on an emulator
on 2026-11-24).

Desktop `rfd` takes extensions, so this translation does not exist on the desktop path and
happens only before the Android native bridge.

## `for_extension`

Why the table is so wide: it also decides "what can be seen in the picker". Leaving out one
extension makes that kind of file unselectable in the system picker, and the user cannot
know it was filtered out.

## `for_extensions`

Why "one unknown extension disables filtering entirely": once `EXTRA_MIME_TYPES` is given,
DocumentsUI shows only matching files. Missing one extension greys those files out, and the
user only sees "my file disappeared". It is better to not filter (everything selectable, a
wrong pick is reported by the later format check) than to hide files. An empty list means
the native side does not send the extra, which shows everything.

## Tests

`an_unknown_extension_disables_filtering_entirely` asserts "empty" on purpose: showing all
files is better than hiding the user's files.
