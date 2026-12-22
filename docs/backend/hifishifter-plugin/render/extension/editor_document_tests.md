# editor_document_tests.rs

Source: `backend/hifishifter-plugin/src/render/extension/editor_document_tests.rs`

Regression tests for the terminal wording of `editor_document`.

## Why these tests are a separate group

User report: in Cubase the plug-in window opens, but every command answers "document closed", and
the UI tells the user the editing session has ended and to close and reopen the plug-in window.
The log showed that Cubase never queried `IPlugInEntryPoint`, never created the document
controller, and was still unbound at `setActive`: the state was "never bound", not "closed".
Following the hint and reopening the window walks exactly the same path and returns exactly the
same error.

The two cases pin "never bound" and "bound then closed" as two distinguishable readouts.

## Bound then closed

Testing only "never bound" would let an implementation that reports both cases as
`ARA_NOT_BOUND` pass, which is wrong for users who really do need to close and reopen the window
(reopening does fix it).

The test does not assert which terminal fires. Closing the document also calls `stop_editor()`
(the host's real teardown order), so `FX_PROCESSOR_CLOSED` is hit first; only a document destroyed
alone with the owner left open reaches `DOCUMENT_CLOSED`. Both mean "session ended" and give the
user the same guidance. The test pins which message it must not be, not which exact one it is.

## `document_closed()` keeps `bound_once`

The host calls `document_closed()` while tearing the plug-in down. If it also cleared
`bound_once`, every later query would become `ARA_NOT_BOUND`, a false diagnosis ("the host never
bound") for a host that did bind. The wording of `editor_document()` branches on this flag, so it
must be monotonic.

## Terminal sessions never queue requests

The frontend gate (`services/sessionGate.ts`) skips the IPC, but the backend must still refuse:
any future call site, or a direct path bypassing `invoke()`, must not queue a request into an
already-terminated session. That would use up the 32-task budget, wake the actor and answer the
same terminal error again (the reported "same error answered 19,056 times" formed this way).

The assertion sits at the `editor_session()` level because the `webview` command dispatch is
`link.owner().and_then(|owner| owner.editor_session()?.enqueue(..))`: a terminal state is blocked
by `editor_session()` first and `enqueue` is never called, so that is the real guard point.
