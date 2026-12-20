# file_types.rs

Source: `backend/hifishifter-kernel/src/file_types.rs`

The **type-filter vocabulary** of the save-as / open dialogs: the single definition in the whole
repository.

## Why it moved down into the kernel

The same job has four implementations: the plugin uses IFileSaveDialog on Windows,
GtkFileChooserNative on Linux and NSSavePanel on macOS, and the standalone app uses rfd. Each used
to write its own strings, and three unrelated shapes were observed in practice:

- Windows **save-as** never called SetFileTypes: the dropdown held only "all files" and the user
  could write a .zip diagnostics bundle as .txt (the **open** dialog of the same file was right).
- GTK wrote the filter **name** as "*.mid", so the dropdown showed the wildcard instead of the
  type name.
- The app's attachment save-as had no filter at all and could save under any extension.

With names and extensions gathered into one table, the four implementations answer one thing only:
"how to hand this table to the system". Adding a new export no longer requires remembering the
details of four APIs.

## Why it is not in the plugin crate

The standalone app needs it too, and the app does not depend on the plugin. Putting it in the
plugin would force the app to copy it again, which is exactly what this module exists to remove.

## `FileType`

Why String/Vec instead of `&'static str`: the attachment save-as extension comes from the **asset
itself** (a file the user pasted into the notebook) and does not exist at compile time, while the
fixed kinds must be statically available. One type for both lets call sites face a single shape.

### `FileType::new`

Why normalization is in construction: the extension appears in three places (the COM pattern
string, the GTK pattern, the macOS allowedFileTypes). Any of them receiving "MID" or ".mid" makes
the filter silently fail, and the failure looks different on each platform. Rather than writing a
defense in each of the three places, the constructed value itself should have a single form.

### `FileType::asset`

The name derives from the extension ("PNG File") instead of a hard-coded "file": "PNG File" in the
dropdown is the one phrase the user can judge.

### `FileType::is_usable`

Why it is needed: giving the system an empty filter makes most platforms **silently** degrade to
"all files", which is the symptom being fixed. Better for call sites to judge explicitly than for
it to degrade silently.

## MIDI filter

Why two extensions: the app side always accepted mid + midi while the plugin side accepted only
mid. One dialog behaved differently in two places, and a .midi file named by app habit could not be
selected in the plugin.

## Notebook export filter

Why by extension rather than by format enum: the frontend sends only the extension (that is what
the export dialog's option is). An enum plus another mapping layer would turn "the frontend added a
format and the backend did not follow" into a silent empty filter; by extension it at least
degrades to a readable name like "X File".

## Tests

The table is the **only** input of the four platforms. A badly written entry shows up as an empty
dropdown on Windows, as "type mismatch" on macOS and as unselectable files on Linux; all three
symptoms are far from "an extension has one extra dot", hence the consistency test.
