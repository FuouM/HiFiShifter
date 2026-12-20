# platform_services.rs

Source: `backend/hifishifter-plugin/src/editor/platform_services.rs`

The other half of the GUI: file dialogs, reveal in the file manager and open with the default
program.

## Why a separate file

All platform services are called by `gui/client.rs`, and their implementations contain not a line
of decision logic, only system integration. Putting them in `browser_files.rs` would make that file
carry both "path gating" (security criteria, tested) and "pop up a system window" (untestable).

## Two disciplines both sides must keep

1. Open dialogs only on the thread that holds the GUI. The command layer already guarantees that
   commands run on the view thread (`on_message` in `gui/client.rs`); here only a `debug_assert`
   pins the contract.
2. `Ok(None)` means the user cancelled, `Err` only means "the dialog could not be opened". Today
   the two were mixed in `Err` and the frontend showed "cancelled" as a red error, a small defect
   fixed along the way.

The filter has one extension only: the current signature supports one, and multi-select is left for
later (`import_native_audio_file` takes one file at a time).

## `COMMAND_TIMEOUT`

Without a timeout, a broken `xdg-open` would hang the host UI thread, exactly the kind of report
that is hardest to reproduce ("clicked the help menu and the whole DAW froze").

## `gtk_filter`

The name and the pattern must be taken separately: this once wrote the name as "*.mid", so the
dropdown showed a wildcard instead of "MIDI File", a pattern string rather than a file type.

## `run_dialog`

`run()` is synchronous modal: it spins a nested main loop and returns after the user chooses. The
async `response` signal is not used because the command is request-response and the caller waits
for the result inside that one command; an async form would need a state machine per dialog for no
gain.

## `run_command`

`wait` is required (without it a zombie process remains) and so is the timeout (without it the host
UI thread can hang).

## macOS

Dialogs must be on the main thread: `runModal` starts a modal session of `NSApplication`.

`apply_filter` uses the deprecated `setAllowedFileTypes`: the new `setAllowedContentTypes` needs
`UTType`, which would pull `objc2-uniform-type-identifiers` into the dependency tree, one more
crate for a filter is not worth it. The API is marked deprecated on macOS 12+ but still works.
