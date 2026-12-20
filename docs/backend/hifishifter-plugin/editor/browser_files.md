# browser_files.rs

Source: `backend/hifishifter-plugin/src/editor/browser_files.rs`

Plugin file browser. It takes effect only for real directories the user explicitly selected
(`browser_roots`). Directory and metadata reads, create directory, rename, delete and reveal are all
confined to those roots; audio is still imported by REAPER and supplied by ARA. The only exception is the
three read-only media probe commands (metadata / decode prefix / container stream list), which also accept
absolute media paths the user explicitly named; the criterion is `browser_media_path`.

## `EditorSession::browser_media_path`

Division of labour with `browser_path`: the latter is the boundary of "listing and writing": the path
must be inside a directory the user explicitly selected in the native picker, and it may enumerate the
directory. This criterion serves only the three read-only commands: they read a file header, decode the
first seconds of PCM or list the streams of a container, never enumerate directories and never write.

Why only authorized roots would not do: the call sites come from files the user explicitly named: the path
returned by the native "import media" picker, a dropped file, or an entry listed in the file browser; the
first two are in no authorized root. Accepting only roots would silently drop the stream choice of a
multi-track video back to the default stream and leave the drag-and-drop preview without a duration (both
"look usable but do not take effect").

## Non-UTF-8 paths

The browse protocol goes through JSON strings, and a non-UTF-8 path cannot round-trip losslessly:
`to_string_lossy` replaces undecodable bytes with U+FFFD, after which `canonicalize` yields either another
path or fails, and the `?` would make the whole directory listing fail. Rather than list an entry that
errors on click (or makes the page unopenable), it is not listed. This affects only names that cannot be
expressed in UTF-8.

## Hidden criterion

The same as the kernel and standalone App: on Windows hidden is a file attribute, and looking only at a
leading dot would have no effect for Windows users at all.

## Read-only probes

These three commands used to be absent in the plugin entirely, so previews in the file browser were silent,
drag-and-drop previews could not get a duration, and the stream choice box of multi-track video never
appeared. All are read-only; criterion in `browser_media_path`. The preview is capped like the standalone
App: it needs only the first seconds, and decoding a 1-hour track whole eats gigabytes. `maxFrames` is
given by the frontend (default 10 s at 48 kHz).

## `collect_folder_media`

Why admission must be `browser_path`: the scan recursively enumerates a whole subtree and reports real
file paths, exactly the half the read-only probes must not relax. The authorized roots come from
directories the user explicitly selected in the native picker, the same boundary as listing and writing.
Why the output goes through `display_path`: `browser_path` uses `canonicalize()`, so paths carry the
extended-length prefix (`\\?\` followed by the drive path), and these paths are then handed back to REAPER
to create items. With the prefix removed they match the form shown by the file browser and returned by the
host picker.

## Write operations

Why the plugin can do them: they change the material directories the user selected in the file browser,
not the host project and not the ARA grant scope. They used to fall to "file browser operation
unavailable", so "new folder / rename / delete" in the browser looked usable and nothing happened when
clicked. The boundary is still `browser_path`: the path must exist and lie inside a root the user
explicitly selected. The target of a new directory does not exist yet, so the parent plus the name itself
are validated.

`delete_paths` defaults to the recycle bin and not permanent delete: what is deleted in the browser is user
material, outside this app's undo stack, and permanent deletion is irreversible (the frontend passes
`permanent` only for Shift+Delete).

## `reveal_directory`

Why this is not a "host restriction": the plugin has already opened the native folder picker inside the
REAPER process ([`pick_directory`], using the same `Win32_UI_Shell` feature). The Help menu used to only
report the path without opening it, with the reason "an external program should not be launched from the
host process", a policy that contradicts the folder picker already running and forced the user to copy the
path by hand. So it really opens it now; on failure the caller still reports the path to the user
(selectable, copyable).

## `pick_directory`

The parameter is `NativeWindow` (`usize`) and not `HWND` because the handles of the three platforms are
unrelated and the caller is the platform-independent `gui/client.rs`; the integer becomes `HWND` /
`NSView*` / `GtkWidget*` again inside the platform implementation, the only place that knows the type. The
macOS/Linux version also returns `Ok(None)` and not an error: "user cancelled" and "the dialog cannot open"
are different things, the former normal operation and the latter a fault; they used to be mixed in `Err`
and the frontend showed a cancel as a red error.

## `pick_save_path`

Why not `rfd`: the plugin does not pull in Tauri, and `IFileSaveDialog` is in the same `Win32_UI_Shell`
feature; pulling in one more dialog library just to pop up one window is not worth it. Cancel
(`0x800704c7`, `ERROR_CANCELLED`) returns `Ok(None)` like the folder picker.

Why an empty filter is rejected explicitly: handing the system an empty COMDLG_FILTERSPEC silently
degrades to "all files", which was exactly the symptom fixed here (users saved a .zip diagnostic bundle as
.txt); a readable error is better than a dialog that looks normal and constrains nothing. The three
HSTRINGs must live until `SetFileTypes` returns because PCWSTR is only a raw pointer (the same note as in
`pick_open_path`). The save dialog used to call only SetFileName + SetDefaultExtension, so the type
dropdown was empty and "all files" was the only choice; the open dialog of the same kind (see
`pick_open_path`) was always right, so this was no platform limit.

## `pick_open_path`

Why the plugin pops the window itself: the standalone App uses `rfd` for the same window and the plugin
pulls in no Tauri/rfd; `IFileOpenDialog` is in the `Win32_UI_Shell` feature `pick_directory` already uses.
The command name equals the App's (`open_midi_dialog`), so the frontend does not need to branch by mode.
