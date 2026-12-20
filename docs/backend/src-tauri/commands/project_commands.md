# project_commands.rs

Source: `backend/src-tauri/src/commands/project_commands.rs`

Tauri command wrappers for the project domain, moved out of the `commands.rs` facade. The
implementation lives in `commands/project.rs`.

## Dialog commands are async

System file dialogs are blocking calls. A synchronous command would stall the WebView IPC
thread for as long as the dialog is modal: on desktop the symptom is "the dialog is open and
neither the progress bar nor the status bar refresh", on mobile it is a plain deadlock. The
panic guard therefore moves inside the blocking task; semantics are unchanged (a panic is still
turned into a failure value). `pick_project_save_path` (in `project_save_commands.rs`) follows
the same reasoning as the dialogs section of `commands.rs`.

## `save_project`

Plain save is more than writing JSON: the no-path branch opens an rfd dialog, and "save as
.zip" compresses and copies every referenced media file (possibly several GB). A synchronous
command runs inline on the WebView IPC thread (the UI main thread on Windows), so during a
large save the window and all other IPC would stall, which contradicts the design rule of
`save_project_to_path`. A panic in the task is collected by `spawn_blocking` as a `JoinError`,
which is equivalent to the containment of the old `guard_command`.

## `list_projects`

No `spawn_blocking` is needed: it only reads directory metadata and does not parse project
contents, so listing 20 projects returns in milliseconds (see `project_library_entries` in
[project.md](project.md)). It is still wrapped in the panic guard: a sync command runs inline
on the WebView IPC thread, and a panic would cross the Win32 boundary and abort the app
(`docs/thread-model.md`, rule 1). Although directory enumeration only reads, a new code path
should not rely on "it happens not to panic right now".
