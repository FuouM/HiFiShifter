# history.rs

Source: `backend/hifishifter-plugin/src/host/history.rs`

Capability abstraction of the undo history.

## Why a trait

The "host history" used to be the concrete type `Arc<NativeHost>`, so "the host provides no undo
stack" could only be expressed as `None`, and call sites skipped with an `is_some()` match guard.
Skipping meant `history_step` / `history_seek` were **silent no-ops** on hosts that do not expose
an undo stack (Cubase / Logic / Studio One): the user pressed Ctrl+Z and nothing happened, with no
hint.

Turning "no host history" into an **implementation** (`LocalHistory`) instead of a skipped branch
gives all three commands definite behaviour: use the host's stack when it provides one (staying
consistent with the host's Ctrl+Z), otherwise the plugin-managed one (`TimelineHistory` of
`crate::editor::session::EditorSession`, whose parameter/geometry checkpoints are always recorded).

## Why jump is not a pure synchronous trait method

REAPER's undo must **wait for in-flight writes to settle** before jumping (otherwise it lands in a
half-applied edit state). That path needs the document, the view and an async barrier, which a
single function call cannot express. So the trait owns the **discriminator and snapshot**, and the
jump is routed by `backend()`: `"host"` takes the existing async path, anything else the local queue
(local commands naturally queue behind already enqueued writes and need no extra barrier).

## `HostHistory::backend`

A string rather than a bool because it is part of the **cross-process contract**: the frontend
decides by it whether `label` is an op key (look up `history_op_*`) or a readable host string
(shown as is). See `UndoHistoryPanel::labelOf`.

## `LocalHistory`

Holds a `Weak`: the session and the document live equally long and the authority object is built on
demand by the owner, so a strong reference would form the cycle
`owner -> authority -> editor -> document -> owner`.

## `NullHistory`

Not `None`: a call site must not skip a command just because "there is no session yet"; skipping is
a silent failure. An honest empty stack makes the UI show "no history", which is the fact.

## Test

Regression: `get_history_state` / `history_step` / `history_seek` once used
`project_history_host().is_some()` as a match guard, so on hosts without an undo stack they fell
into the generic branch and were dropped silently. Now "no host undo stack" is the `LocalHistory`
implementation and the snapshot carries `backend: "local"`; the frontend localizes by op key.

The test must close the document: `fixture()` registers region identity in the **process-wide**
`region_owners()` and starts an actor thread; if it is not closed, later heavy tests (real ONNX
rendering, 3-minute material) compete with the leftover session, showing up as unrelated UI
commands timing out after 5 seconds.
