# folder_scan.rs

Source: `backend/hifishifter-kernel/src/folder_scan.rs`

Directory scan of "import folder": expands one or several directories into a media file list
**grouped by directory**.

## Why this layer is in the kernel

It only enumerates the file system and filters extensions and touches no host API, so the
standalone app and the ARA plugin can use the **same** implementation. It used to live only in the
app's `commands/file_browser.rs`, out of the plugin's reach, so "import folder" was dead in the
plugin (the scan command did not exist). Copying it into the plugin would be another dead end: once
the media-extension list has two copies, the two sides drift apart (see `crate::media` and the
existing alignment test with the frontend `fileKinds.ts`).

## Why it is not an option of `search_files_recursive`

The latter is "finding things": it has relevance ranking and `max_results` truncation. Truncation
is right in a search (the user sees the first N) but in an import it is **data loss** (the user
thinks everything came in). This module only enumerates and groups, never sorts and never
truncates by relevance; the only truncation is the total cap, and it must report `truncated` so
the frontend can confirm.

## `DEFAULT_MAX_COLLECT_FILES`

20,000 matches the known magnitude of "more than twenty thousand files in one directory" reported
by users: it lets normal large directories import in one go while stopping cases like "accidentally
dragged a whole user-profile folder" that would freeze the app. Hitting the cap does **not
truncate silently**; `truncated` is returned for the frontend to confirm.

## `FolderMediaGroup::has_subdirs`

Provided even when not recursing: the frontend uses it to decide whether to show the "recursive
import" option, and showing it must not depend on whether this scan actually recursed.

## `is_hidden_entry`

Why Windows cannot just check for a leading dot: on Windows hidden is a file attribute
(`FILE_ATTRIBUTE_HIDDEN`), and files like `desktop.ini` / `Thumbs.db` do not start with a dot. A
prefix-only check does nothing for Windows users.

Why system files do not follow the switch: `System Volume Information` / `$RECYCLE.BIN` carry
`FILE_ATTRIBUTE_SYSTEM` and should not be seen even when the user turns on "show hidden files";
Explorer has a separate default-off "hide protected operating system files" option for this.
Rather than add another switch, they are always hidden here: showing them only leads to accidental
deletion.

## `reject_reason`

Why drive roots must be blocked: the file browser also shows drive entries as "directories", so
"directories are draggable" would make a drive root a drag target, which with recursion on equals a
whole-disk scan.

Why "empty parent" instead of matching a drive-letter shape: a path like `C:` merely looks like a
drive letter; UNC (`\\server\share`) and other platforms' root forms would slip through shape
matching. A structural criterion is steadier: every root has no parent directory.

## `collect_folder_group`

Why files are not sorted: sorting uses the frontend `compareFileNames` (a hand-written Explorer
order). A second copy here would inevitably drift from the frontend, and "the same directory shows
two orders in two UIs" is a pit this project already fell into. Only **deterministic traversal**
is guaranteed (subdirectories sorted by lowercase name); the order of files inside a group is left
to the frontend.

- Cycle guard: junction / symlink directory cycles would overflow the stack of an unguarded
  recursion.
- The file cap is applied **here** rather than after all groups finish: otherwise truncation would
  be whole-group granular, and a directory with 30,000 files would blow through `total` before
  being dropped.
- Subdirectories sort by lowercase name: `read_dir` order is decided by the file system, and
  without sorting "which group creates tracks first" would vary per machine, making the import
  result irreproducible.
- A subdirectory's label is a **relative path** (`Takes/Sub`): the frontend builds the track tree
  from it, so the name already carries all the information of "where this directory came from".
