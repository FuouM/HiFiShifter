# common.rs

Source: `backend/src-tauri/src/commands/common.rs`

Helpers shared by the command layer: the panic guard for sync commands, the main-thread command
beat, breadcrumbs, and the shell-reveal helpers.

## `PanicFallback`

Sync Tauri commands run inline on the WebView IPC thread, and a panic crossing the FFI boundary
aborts the whole app. `guard_command` needs a fallback of the same type as the return value, but
most payloads have no `Default` (and a default zero value is not necessarily the "failure"
semantics). Centralising each payload's failure shape in a trait implementation lets the command
wrapper layer use a single `common::guarded(...)` line instead of every wrapper inventing its own
error data.

`panic_fallback(command)` receives the command name. Most shapes ignore it; `serde_json::Value`,
`TimelineStatePayload` and `Result<T, String>` put "panic in command: <name>" in their error,
which is exactly what the hand-written fallbacks used to spell out per wrapper.

## `command!` (commands.rs)

Most sync wrappers in `commands/*_commands.rs` are written as

```rust
command! {
    pub fn get_midi_tracks(state: State<'_, AppState>, midi_path: String) -> serde_json::Value {
        midi::get_midi_tracks(state.inner(), midi_path)
    }
}
```

The macro adds `#[tauri::command(rename_all = "camelCase")]` and runs the body under
`common::guarded(stringify!(name), ...)`, so the command name is written once and the fallback
comes from the return type. Arguments pass through unchanged (names, order, types: the IPC wire).
Commands that need something else (async, a custom fallback, no guard, `mut` arguments) keep the
explicit attribute form. Registration stays in `generate_handler!` in lib.rs, which the frontend
wiring test and `check-command-gating.py` read; `check-command-args.py`,
`check-main-thread-work.py` and `check-history-commands.py` read both forms.

## `guard_command`

Coverage: all sync commands in `commands.rs` are wired (previously 23 read-path / config commands
were bare delegations whose panic would cross the FFI boundary and abort the app). `process_audio`
runs through `spawn_blocking` and is structurally contained by the task boundary. New sync
commands must be wired through the guard here; new return types must implement `PanicFallback`.

Main-thread beat: sync commands run inline on the WebView IPC thread, which is also the window
message pump. `guard_command` is the single entry of all sync commands, so recording the current
command here leaves exactly one writer and one reader (`diagnostics::main_thread_beat`) for "what
was the main thread running when it hung". `leave_command` must run on the panic path too: a missed
leave leaves the "current command" stuck on a long-finished command, and the next hang gets blamed
on something unrelated.

Modal waits are excluded from the timing: waiting for the user to pick a file is not "main thread
busy". `ExternalWaitScope` books those waits in a thread-local ledger and only the delta across the
call is subtracted, so normal commands are timed unchanged.

Timing is taken here because the commands run inline on the message-pump thread; before this,
"how long did it take" was unobserved: on site only the log going quiet was visible, not which
command held the pump.

## `guard_json_command`

Tauri sync commands run **inline** on the WebView IPC thread. A panic unwinds through the Win32
message loop's `extern "system"` boundary, which under Rust 1.71+ semantics aborts the whole app.
Async commands are already structurally contained by tokio's task boundary, so sync commands rely
solely on this explicit guard.

## `timeline_error_payload`

The `TimelineStatePayload` "command failed" shape (shared by the panic guard and error paths).
The error goes into `missing_files` because the payload has no dedicated error field and the
frontend's existing convention is to put failure information there (see the midi import
`error_payload`); the panic guard follows the same convention so the frontend needs no new branch.

## Waveform panic guard

It is the same guard as `guard_command` with a different return type
(`WaveformPeaksSegmentPayload` instead of `serde_json::Value`). It currently has **no call site**,
meaning waveform commands actually lack this containment. This is "a safety net written but not
wired"; deleting it would bury that fact, so it is kept and annotated until a dedicated decision
(wire it or delete it explicitly).

## `reveal_paths_in_file_manager`

Existing files are **multi-selected and highlighted**; when everything is a directory the first
directory is opened.

The implementation lives in `platform::share`: mobile has no "highlight some files" action (the
system file manager does not accept the request and `revealItemInDir` is a no-op there). The
convergence layer splits into two paths there: desktop reveal and mobile "tell the destination".
Keeping it in this file would need `if is_mobile` in business code, which the repository forbids.

Why Rust instead of the frontend `@tauri-apps/plugin-opener`: `opener:default` actually only
grants `open-url` / `reveal-item-in-dir` / `default-urls`, **not `open_path`**, while the Rust-side
`OpenerExt` call does not pass through the ACL. The repository already has four call sites using
this approach (log directory and zip in `diagnostics.rs`, cache directory and export products in
`cache.rs`).
