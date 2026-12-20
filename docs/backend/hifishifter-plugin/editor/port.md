# port.rs

Source: `backend/hifishifter-plugin/src/editor/port.rs`

The single entry for page commands: every format shell sends commands into the shared edit session
through it.

## Why this layer is needed

The semantics of edit commands exist once (219 commands, all in [`crate::editor::commands`] and
[`crate::editor::session::EditorSession`]): queueing, tickets, history, render invalidation, host
write-back. The glue from page to session used to be written per format: one in the VST3 GUI
thread and another in the CLAP shell (which only answered "not wired"). The two glues differed only
in "what the receipt envelope looks like", yet the same command behaved differently in the two
formats.

The glue is collected in one place: `EditorPort::request` only does "queue, wait for the receipt,
unwrap the envelope", and the format shell translates its own page message into `command`, `args`
and wraps the result into its own envelope. No command is implemented here; that belongs in the
only place where commands are implemented.

## `REPLY_TIMEOUT`

Same as the VST3 page. The frontend's own timeout (`commandTimeoutMs`) is longer, so the plugin
times out first and hands the page a deterministic error; in the reverse order the page gives up
first while the command keeps running, and a user retry stacks a second one.

## `EditorPort::is_bound`

Callers ask first: the Capture form has no ARA document, so no edit session can be built; the shell
must tell "this form has no edit backend" from "command failed", otherwise the user sees a
misleading error.

## `EditorPort::request`

Capture commands are caught here: all their state is on `ExtensionOwner` (capture store, take,
observation bits), while session dispatch only gets the `EditorSession`, which cannot reach the
owner. The VST3 view layer uses the same `capture::commands::handle`, so the two formats do not
diverge on what "press record" really does.

Receipts are filtered by id because several commands can be in flight on one view (the page sends
in parallel) and the arrival order is not guaranteed; taking another's receipt would return the
result of another command.

## `EditorPort::reply`

The envelope lives here too: "how a command runs" and "what the receipt looks like" are two ends of
one contract. If each shell assembled it, drift such as "the ok/value field names of VST3 and CLAP
differ" could only be found by reading two files. Embedded views use the same shape in
`gui::client`.

## `EditorPort::poll_events`

Polling rather than callbacks: events must be delivered by the shell on its own thread (WebView2
`PostWebMessageAsJson` has thread affinity), while the edit session produces events on the actor
thread. Polling keeps the thread boundary in the shell, and the port assumes no UI runtime.

## Test note

`ui_settings_and_prefs_are_served_by_the_shared_store`: the CLAP shell once answered `ui_kv_*` from
an in-process `BTreeMap` in `protocol.rs` and answered `save_ui_settings` with `{"ok":true}` at
once, so the "lock parameter lines" switch had no effect in the CLAP editor
(`lock_param_lines()` always read the default) and language/theme were lost after closing the
window. The case goes through the page path (`EditorPort::reply`) and asserts that the shared
storage changed, not that the receipt looks successful.
