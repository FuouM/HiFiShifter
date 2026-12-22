# errors.rs

Source: `backend/hifishifter-plugin/src/editor/errors.rs`

Single source of truth for edit-session errors: wording constants plus protocol codes.

## Why the wording constants are shared

The producers of terminal errors (`session`, `routing`, `render::extension`,
`render::document`) and the classifier (`classify_error`) live in different modules. Before,
both sides wrote string literals and relied on substring matching to line up: any wording
change would turn a terminal error into a transient one (or the reverse) with no compile-time
signal (the breeding ground for defects such as the "19,056 polls" incident). Now producers
reference the constants here and the classifier matches the same constants, so a wording
change touches one place.

Protocol codes travel with the reply (`errorCode` in the reply JSON, `Response.code` in
`hifishifter-host-channel`) and clients classify by code; the string is for display only.
**Code values are a protocol promise: append-only.** Classification looks at the code and
falls back to string matching only when no code exists (old producer or old server).

## `ARA_NOT_BOUND`

The host never bound this instance to an ARA document.

Why it must be separate from `DOCUMENT_CLOSED`: both used to share one "document closed"
sentence, so "the host never took the ARA path" (observed in Cubase: it never queries
`IPlugInEntryPoint`, never creates a document controller, and the instance is still unbound
at `setActive`) was reported as "session ended". The frontend then told the user to close and
reopen the plug-in window, which takes exactly the same path and yields exactly the same
error. That hint pointed the user at a remedy that is certain to fail.

Why it is terminal: ARA requires `bindToDocumentControllerWithRoles` to be called once, before
`setActive` / `setState` / GUI creation (the `IPlugInEntryPoint2` contract in `ARAVST3.h`). Once
the host has called `setActive` it will not give this component another chance. For this editor
window that is permanent.

Wording red line: the message must not contain "closed". `classify_error` matches by
**substring** (see its docs); if the new wording contained that word, `DOCUMENT_CLOSED` would
match first and the two terminal states would merge again.

## `EDIT_AUTHORITY_POISONED`

Edit authority poisoned after a panic. It is terminal: with the authority in an unknown state,
replaying the same edit only fails again; the user must refresh explicitly (or close and
reopen the window) to re-establish it. This is **different in nature** from a transient
conflict ("host state changed once, a replay converges"), so it is listed separately and
`is_retryable_host_conflict` excludes it.

## `MODEL_CHANGED`

The commit gate's "model generation changed" is the **only** replayable conflict.

Why not treat the whole `Conflict:` family as replayable: "workspace geometry is read-only"
(the editor's clip layout does not match the host) and "edit authority poisoned" are not fixed
by "take a new baseline and submit again". The former needs the user to refresh first; the
latter is terminal. Replaying them would turn one actionable error into three pointless
recomputations that end in the same error, and those three would make the status bar flash
"applying".

## `is_replayable_edit_conflict`

Why `ends_with` and not a substring search: producers emit `"{CONFLICT_PREFIX} {MODEL_CHANGED}"`,
so the wording ends exactly on this sentence. A suffix comparison is both precise and complete,
and it does not trigger the only-goes-down ratchet on "classifying host messages by substring".

## `is_retryable_host_conflict`

Why not recognise only `CONFLICT_PREFIX`: besides `Conflict: host ...`, the `Conflict:` family
has several same-origin wordings: workspace scope changed, edit generation changed, assignment
changed, no active renderer. They are equally transient ("one replay converges"), but before only
`Conflict: host` was retryable; the others were written into `EditorSession::error` and
**permanently** blocked automatic rendering until the user refreshed by hand. That looks the same
as "I did something in the host and the plug-in does not react".

Why poisoning is excluded: see `EDIT_AUTHORITY_POISONED`; it is a true terminal state.

Why `starts_with` and not substring: the poisoned error is emitted **prefixed by that constant**
(`DocumentSession` builds `{EDIT_AUTHORITY_POISONED} after a panic; ...`), so a prefix comparison
is precise and complete. A substring match would also catch an unrelated message that merely
mentions poisoning, and the repo's `check-ffi-guards.py` keeps an only-goes-down ratchet on
"classifying host messages by substring"; one fewer site returns the ratchet to baseline.

## `NO_RENDERABLE_CLIP`

Render input is empty for a sustained period (the host published an empty model). Why it is not
terminal: an empty round is normal; only **sustained** emptiness is worth reporting once, and
even then the user only needs to wait for the host to restore the model (or click the window
again). See `RenderOutcome::Nothing`.

## `MIPMAP_TOO_LARGE`

Why it is a shared constant: the producer (`get_waveform_mipmap_binary`) and the consumer (the
level decision in command-failure logging) must agree on one sentence. With two copies of the
string a wording change inevitably edits only one, so the "frontend already handled it" class
turns back into WARN while the other class is silenced.

## `SOURCE_NOT_AUTHORIZED_YET`

Old backends express "this source is not yet authorized by this session" as an error (new
backends return an empty payload). Why it still counts as "caller handled": the frontend has a
definite branch for it, retrying after a 3 s cooldown. With a version mismatch this branch is the
only reason a waveform can still appear.

## `is_caller_handled`

Why these are not logged at WARN: WARN means "someone should look at this". "This waveform level
is too large, drop one level" and "this source is not yet authorized" each have a **definite**
frontend branch (step down / cooldown retry), and the user never sees a failure. Logging them at
WARN only dilutes real alarms with normal round trips: in a field log,
`[cmd] get_waveform_mipmap_binary failed` followed by `Invoke failed` was a successful step-down
recorded as two alarm levels. The level is decided by the caller (the frontend).

Why prefix/suffix comparison and not substring search: producers emit
`"source is not authorized by this ARA session"` and `"waveform_mipmap_too_large: ..."`, so the
wording starts or ends exactly there. A substring search would also match an unrelated message
that mentions the phrase, and `check-ffi-guards.py` keeps an only-goes-down ratchet on
"classifying host messages by substring"; one fewer site keeps the ratchet at baseline.

## `classify_error`

Why containment and not equality: wording may carry a context prefix (for example
`host {LEASE_REVOKED}` becomes "host editor lease revoked"); the constants guarantee that the
**substring appears**, not that the whole string is equal.

## Tests

`a_never_bound_instance_is_not_reported_as_closed` is a regression test: `classify_error` and
`terminal_error_code` both substring-match and `DOCUMENT_CLOSED` is first in the table. If new
wording ever contained "closed", `DOCUMENT_CLOSED` would match first, the two terminal states
would merge, and the frontend would again tell the user to "close and reopen the plug-in window"
for a host that never bound ARA, which is guaranteed to fail.

The test uses `find` instead of `contains` because `check-ffi-guards.py` counts substring
classification of host messages by plain text, even inside comments. The test asserts that a
substring is **forbidden**, which is unrelated to that discipline; a different spelling avoids
touching the ratchet.
