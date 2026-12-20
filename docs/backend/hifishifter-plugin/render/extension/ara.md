# ara.rs

Source: `backend/hifishifter-plugin/src/render/extension/ara.rs`

ARA document binding for `ExtensionOwner`, region assignment handling, and the offline /
background render preparation (`prepare`, `prepare_job`, retry scheduling, snapshot integrity
scan). This page holds the rationale that used to live in the source comments.

## `NEXT_WRITER_ID`

The counter is module level rather than a function-local static. ARA binding
(`bind_to_document`) and Capture activation (`arm_capture_rendering`) each used to keep a counter;
in a session where both modes coexist the first ARA instance and the first Capture instance were
both 1, and the bypass vote table, the `[ara] writer N ...` log lines and the diagnostics bundle
merged two instances into one identity.

An id is issued only when the current one is 0: `writer_id` means "instance identity", not "binding
ordinal". `arm_capture_rendering` claims to be idempotent, yet the host really calls
`setupProcessing` again on bus / sample-rate reconfiguration, and a fresh id each time would change the
instance identity mid-life so diagnostic readings no longer line up. A real race during issuing is
covered by the CAS (the losing candidate is void, leaving holes in the sequence: identities being
distinct is the goal, contiguity is not).

## `OfflineReadiness`

A third state instead of a `bool`: the difference between "not ready" and "ready" means nothing in
the field, where the user sees "the export is silent". Naming which part is not ready (capture
session / curves, or the render snapshot) saves guessing in the next report whether the curves were not
loaded or the snapshot was not published.

## `FlightTicket`

`PreparationQueue` keeps only the newest pending job: a later `request` drops the earlier one and the
code inside that closure never runs. A guard created inside the closure can therefore never be
created, while a gate set outside and returned only at job end would stay "in flight" forever, so this
instance would never recompute again, silently. The ticket is moved into the closure, so dropping the
job drops the ticket and returns the gate.

## `owner_refresh_self`

The pair of actions used to be one whole-project host enumeration (folder tree + item x take of every
descendant track). Letting each instance's bind/assignment callback walk all owners multiplies the cost
by the instance count: the k-th instance enumerates k times, inserting 52 instances totals about 1,352
full enumerations, all on the `bindDocumentToExtension` stack the host enters synchronously (measured:
insertion blocked for 5.67 s).

Geometry stays synchronous because it is the basis of this instance's write-back target: its take FX
placement, which take `parent(2)` points to and which inventory item belongs to it must be right on the
first tick after a binding/assignment change, or dragging the FX writes into someone else's take. Its
cost is this instance's own region count (one playback region per instance in REAPER, usually 1),
independent of document size, which satisfies I-R1-1 (host calls per per-instance callback are
independent of document size).

The inventory is only registered: enumeration is the one `O(instance x item)` piece of work and one
structural change calls it a hundred times (105 in 5 seconds in the field). Registering writes two
atomics; the document gate settles once after the host calms down (see
`crate::render::document::StructureGate`).

## `ExtensionOwner::bind_to_document`

Binding again while bound: only "the same live document" is a duplicate. The invariant changed from
"an instance binds one document" to "an instance serves one live document at a time", because the host
order is uncontrollable: REAPER may issue bind for a new project before the old document closed. `closed`
is still false then, and refusing everything would leave the new document without a renderer forever (the
user-reported "after reopening it only shows waiting for host audio; deleting the plug-in and adding it
again fixes it"). `bound_once` is not cleared: it is the historical fact "this instance was ARA-bound", and
clearing it would make "document closed" silently degrade to `ARA_NOT_BOUND`, stating something that
never happened.

All warnings in this file go through the rate limiter: they are per instance or per owner, which in a
53-instance project means 53 lines. Rate limiting loses no information, since the suppressed count appears
in the next line and the repetition is itself a conclusion.

Clearing is a write too: every assignment write point must advance the instance version, otherwise the
invariant "the authorization criterion only looks at the version" gets a silent gap. Placement is a fact of
this binding: a processor instance reused for another document may also be moved by the host from track FX
to a take (the user drags the FX); keeping the previous verdict would make the next bypass sample read the
other chain.

### Assignment observer

Per-key filtering instead of voiding the whole batch: `resolve` is all-or-nothing, so one bad key (cross
document / destroyed) makes the whole batch `Err`. The host re-sends the current assignment as a whole and
after a split often includes the key of the destroyed parent segment; voiding the batch would also drop the
new region, shown as "after a split it neither sounds nor shows" with no hint. Only the bad key is removed.

The two versions each have their place: `scope_revision` is a document-level fact (an assignment on this
document changed) serving the union-semantics readers (workspace / geometry / inventory);
`assignment_revision` is this instance's fact and serves this instance's authorization criterion and render
cache key. Putting the latter into the former's old role was the positive feedback of 52 instances revoking
each other's authorization and re-rendering each other (see the field description).

The unchanged-assignment log is debug level and rate limited: the host re-sends the same assignment many
times in one edit (three times within 1 ms was measured; 1,090 lines in 136 seconds in the field). It is a
heartbeat, not an event; the `changed` branch handles invalidation and notification.

Only a really changed assignment invalidates. Re-sent identical assignments used to `clear()` unconditionally,
each revoking the audible snapshot to a null pointer so `copy_block_at` wrote zeros sample by sample, which the
user heard as a short silence gap every so often, followed by another whole-vocal neural synthesis. Unchanged
assignment means unchanged render input, so nothing should be invalidated.

`invalidate_generation` instead of `clear` follows the same conclusion as `DocumentSession::clear_renderers`:
after `clear`, `copy_block_at` returns 0.0 per sample and bound instances always have `layered == false`, so
there is no fallback and the whole stretch is pure silence. An assignment change should only invalidate "is this
snapshot the current content", not stop it from being audible; the real clearing belongs to "this instance no
longer renders" (`stop_editor` / close).

The per-owner loop must not emit an unlimited WARN: `owners` is all instances (one per region in REAPER, 53
measured) and the assignment callback arrives on every edit; a systematic "instance state cannot be resolved"
problem would print dozens of lines instantly. With the rate limiter it is still visible at a glance, with a
suppression count.

Only do the instance's own three things: the old code made every instance's assignment callback walk all owners
for "refresh geometry + refresh inventory + prepare": the k-th instance enumerated the host project k times, 1,352
full enumerations for 52 instances, all on the host's `bindDocumentToExtension` stack (5.67 s block measured). Now
the own geometry/inventory is refreshed at once (it concerns this instance's write-back target) and the rest is left
to the 20 ms view timer, which already has throttling and token gates.

### `EDITOR_VIEW` in `supported`

The ARA SDK contract for `ARAPlugInExtensionInstance` is bidirectional: "Plug-ins must provide all interfaces that
have been requested by the host through the role assignment, and suppress interfaces explicitly excluded by the
roles - e.g. if the host did not assign kARAEditorRendererRole even it was known, editorRendererInterface will be
NULL."

Only playback + editor were declared before, so `enabled = supported & (!known | assigned)` could never contain the
view role and `editorViewInterface` was always NULL. Cubase assigns exactly `[editor,view]`, and per the contract it
uses `editorViewInterface` to communicate selection and hiding ("Selection and hiding of host entities is
communicated to editor view plug-ins"), which happens the moment the editor opens; the measured crash was 7 ms after
`IEditController::createView`, a null pointer read inside `araservice.dll`. The library side had long implemented it
(`ARAEditorViewInterface` notifySelection / notifyHideRegionSequences); only this declaration was missing.

### Binding tail

- T-B0-1: the ledger's `bound` had no writer and was always false, so the reading lied.
- `bound_once` is set on successful binding so `editor_document()` reports `DOCUMENT_CLOSED` instead of
  `ARA_NOT_BOUND` afterwards (they mean entirely different things to the user). The mode is settled as well, since
  `mode()` checks `bound_once` first and the atomic write keeps readers that skip it consistent.
- The playback-ownership report goes last because it has to see all instances, including the `writer_id` just
  written. The role set only changes at binding and at assignment changes (the observer), and both report.
- A new document must start from a full enumeration: `ui_tracks` / `region_items` are document-level caches and
  empty after a rebind; waiting for the 20 ms timer would wait for the throttle window to expire. One synchronous
  sample here lets the UI see items and authorized media in the frame the binding succeeds (own work only, see the
  observer).
- Trigger point 2 (instance bind): when reopening a project the archive may arrive before the model, when no owner
  exists yet, so the single merge entry (`prepare_renderers`) would wait for the host settle. Binding is the first
  certain moment the graph has grown, so one more attempt is made here.
- T8, print the graph reading: when binding succeeds the host graph is usually not built yet (regions arrive later),
  so the line is almost always all zero; its value is when it stays zero: at the next restart report, `ctx=0` here
  means the host either sent no graph or we rejected it, with no need to infer from bit masks. It is lazy and keyed per
  document because `graph_summary_of` locks the document, reads ten counters and formats a long string, and is called
  52 times in a creation storm with identical conclusions. `emit_limited_lazy` does not even build the string when
  limited, and with per-document keys a load leaves one line while the "stays at zero" signal is kept.

## `document_closed`

It is not `stop_editor`: the end of a document is not the end of the component. When the host reuses the same
processor to reopen a project the native extension adapter must be kept, otherwise after rebinding no host item is
ever enumerated (see `stop_editor_for_document`). Coverage is recomputed because after this instance leaves,
"does the document still have a playback instance" may flip (the playback instance dies first, leaving an editor
instance): `stop_editor` already set `closed`, so `renderer_owners()` no longer contains self, and the instance left
after the recomputation takes over rendering instead of the whole document going silent.

`bound_once` is deliberately not cleared: bound-then-closed is a real close and the wording must stay
`DOCUMENT_CLOSED`; clearing it would make "document closed" silently degrade to `ARA_NOT_BOUND` ("the host never
bound"), stating something that never happened.

## `assigned_regions`

T1: it shares one criterion with the enumeration/geometry paths. It used to be a second implementation using the
all-or-nothing `resolve`: when the host re-sends the key of a destroyed parent segment during one split, one stale key
failed the whole scope (`ensure_loaded` then returned `Err` for the whole thing and the UI fell back to the degraded
view with only host inventory placeholders). Both paths now share `assigned_scope`, filtering key by key.

Document-level derivation is not allowed here: render inputs are per instance. One REAPER ARA document hosts instances
of several tracks, and the derived union would render the same audio twice. Derivation only serves union-semantics
callers (workspace, geometry, transport).

## `arm_capture_rendering`

Why this step must exist: `prepare()` depends on `prepare_owner` and `preparation`, and those used to be set up only at
ARA binding (`bind_to_document`). A Capture instance never binds, so its `prepare()` returned silently at the first
early exit: recording fine, UI fine, just no sound. That kind of "everything wired but unplugged" fault is hardest to
attribute, so the ARA-independent part of the initialization is done explicitly here. It can be called repeatedly (all
three places are `OnceLock` / overwrite assignments) and is driven by the 20 ms UI timer, so it must be idempotent.

Clock: Capture has no shared clock of an ARA document, so it starts its own; the host playback position is written as
usual by `observe_transport` in `audio_process_inner`, which has nothing to do with ARA. The identity is issued only
once: repeated calls (host reconfiguration / UI timer) must not change the instance identity (see `NEXT_WRITER_ID`).

Why the session is also created here: the only producer of the processed result is the session actor
(`start_capture_render` -> `capture_prepare_job`), and the session used to be created lazily only in the command
dispatch of `webview.rs`, so in a session where the plug-in window was never opened nothing queued a render with curves:
recording fine, timeline has content, playback always passed the host's original sound through (user report).
`setupProcessing` is the one moment the SDK guarantees before any `process`, on the host UI thread; the actor is created
by the session and independent of whether the window is open, so creating it here is enough. Only with material: the
session starts a thread, initializes the model and creates a temp directory (`EditorSession::new_with`); a forgotten
instance sitting on the master bus should not pay that on every `setupProcessing`, and without material it has nothing
to render anyway.

## `prepare`

Why it only queues and never waits: the old implementation had a "first snapshot wait budget" (default 250 ms, tunable
by `HFS_FIRST_SNAPSHOT_MS`): after queuing it did `wait_idle_until(deadline)` on the caller's thread. This function is
almost always called by a host thread (ARA model callbacks, write-back, split, clipboard, view tick), so those 250 ms
were spent on the host's message pump; one REAPER import was judged `AppHangB1` ("stopped interacting with Windows and
was closed"). It was also amplified: a document-level change fans out to every instance of the document (one per
playback region in REAPER, 52 items on one track means 53 instances), so one `endEditing` meant 53 x 250 ms of wait
budget, and each instance could fan out again.

Now it is queue only, never wait. Content before the first block is guaranteed by two things: the `layered` fallback of
the real-time path (when the snapshot is not ready it outputs the host's original sound bus, `input_at`, which is more
honest than zeros and is not baked into the host's ARA cache), and `prepare_offline_blocking` on the offline/export path,
which waits explicitly and is only allowed on a dedicated worker (it refuses directly when `in_host_call()` / the host
thread role is true).

B0: the previous batch of suspicious blocks is reported before any early exit. A Capture instance without material has
`renders()` false, and that is exactly the "just recorded, now playing" moment when the reading is needed most.

## `mark_render_dirty`

All "must recompute" entries converge on this one (see [`RenderDirtyReason`]): fan-out is O(N) and N can be 52. A
document-level change only notifies (`DocumentSession::notify_render_input_changed`) and each instance decides whether
to compute this round. Repeated notification is safe: `wake_prepare` returns directly when one is already running or
pending, and that round sees the latest version in its own transaction when it ends, so coalescing misses no change.

## `wake_prepare`

Bypassed means not rendering: when the host already bypassed this FX (or took it offline / switched the FX chain off), the
synthesis result is consumed by nobody, since the ARA playback renderer is never called while bypassed. The criterion only
trusts the host's own reading (see `sample_host_bypass`); non-REAPER hosts are always Unknown and take the behavior from
before the change. `fresh_host_bypass` is used because `host_bypass` is "the last definitely read verdict", which may be
stale (the host changed track / switched project / unloaded the FX). Blocking rendering on a stale reading would leave the
user without sound after un-bypassing, and "never read" is even less a bypass; both must return to the previous behavior
(render as usual).

Coalescing: when a job of this instance is already in flight nothing is queued. At the end of that round it looks at
`render_dirty` again, and if someone marked it dirty meanwhile it re-queues itself (see `FlightTicket` and
`requeue_dirty`). Coalescing therefore misses no change, whereas queuing once per notification would pile up 52 jobs
fighting for budget in a 52-instance project.

The gate must be returned where the worker is missing: `prepare_inflight` is the coalescing gate, and one missed return
means this instance never recomputes again, a silent permanent stall. Only `Published` / `Settled` clear the dirty bit
(see `PrepareOutcome`): `Deferred` / `Superseded` mean "this version is not finished", and clearing the bit would cancel the
only retry (the first line of `schedule_retry` is also `if !render_dirty { return }`). The gate is returned before the
re-queue: in the reverse order the re-queue sees `prepare_inflight` still true and blocks itself.

## `schedule_retry`

Why it is the single retry entry: the old implementation had two. `requeue_dirty` was pinned by `PrepareRetryGate` to
"three per window" and then stopped permanently; `requeue_superseded_prepare` had its re-queue blocked by
`prepare_inflight` and was structurally dead code. Both could only "try a few times", while the real cause of failure is
"the host's edit round is not over yet", which will certainly end within a few hundred milliseconds, so the right treatment is
"wait a bit and come again", not "give up".

Why the re-queue is honored by the document tick rather than an immediate `wake_prepare`: waking immediately finds
`prepare_inflight` just returned, so `wake_prepare` would queue a job at once and "re-queue within the same millisecond"
would become "spin within the same millisecond". Handing the due time to the 20 ms document tick
(`service_render_retries`) makes the backoff table the interval that really applies.

After a successful publish the backoff resets, so the next real retry starts from 8 ms again. Failures retry too: their
causes are "the host does not give it to me right now" (authorization lost, project changing, snapshot budget temporarily
short), all self-healing, and "no retry" would turn them into permanent silence. Every escalation leaves one line:
`streak` is "how many times in a row it did not get computed"; if it grows monotonically with no following
`[render] published` that is evidence of a stall, and when it returns to 1 every time, each round was re-queued and really ran,
meaning slow, not dead.

## `retry_if_due`

Waking happens here and not through a spin inside `prepare_job`: the wake must occur when no job is running, and spinning inside
`prepare_job` would pin the worker, which is a shared pool.

## `record_prepared`

`assignment` is passed by the caller instead of read here: it must be of the same generation as the inputs of this snapshot.
The inputs were frozen under some assignment version, and reading it at registration time would let an assignment change in
between make the "prepared" version newer than the content, so the next `prepare_job` would take stale content as the latest.
The `published_once` store is "this version really produced output" (see `published_once`): it is written and cleared in pairs
with `prepared`, and together they answer "was this version computed, and is the product still there".

## `try_prepare_offline_once`

It must be non-blocking: callers are `setupProcessing` / `setProcessing(true)` of VST3 and the CLAP counterparts, all on the host
UI thread. The old implementation `sleep(20ms)`-polled up to 15 s: once synthesis did not converge, the host froze for 15 s and the
export ended as "host not responding". Now it does two things: queue the preparation into the respective queues, and truthfully
answer whether it is ready now.

The criterion is the same as `prepare_job`: offline runs only once with no second chance, so it must not bake silence into the product
because "the window was never opened, so the mode is not settled". It shares the "unbound + has material" evidence with the real-time
path (reason: see the same branch in `prepare_job`).

Critically, the session must be ensured first: an offline instance may never have opened the GUI, and the curves then only exist in
`pending_capture_edits`. Without a session the capture path falls back to the "geometry only" timeline and publishes `with_curves=false`,
which is exactly "parameter lines have no effect". The landing place of the synthesis is the actor, not this thread: `rearm_render` only
sets a pending bit and wakes the actor, and the real multi-second synthesis runs in the actor's render task (which has its own in-flight
check, cancellation and retry budget). Queue once without waiting, like `prepare()`: `ensure_preparation` starts the queue and
`worker.request` queues; nothing is queued again while in flight, since that round will see the new version. The outcome is not cared about
here: offline/first preparation wants "are the snapshots ready", decided by the caller on the next round by reading `snapshots.is_ready()`;
the three-valued outcome only affects "queue once more", and this path is "queue once, do not wait" anyway.

## `prepare_offline_blocking`

Dedicated worker only: it is the one offline entry in the whole plug-in that `sleep`s, and it sleeps the calling thread. `in_host_call()` true
is refused directly: that thread is the host's message pump and sleeping 15 s there is an `AppHangB1` (see the module documentation of
`host::reentrancy`). The criterion is "any host thread", not only "inside a host call": view ticks (`plugin_register("timer")`) and ARA model
callbacks are host main threads but not the scope of a `HostCallGuard`, so looking only at `in_host_call()` would miss them, and that is exactly
where the old `AppHangB1` happened.

Why Capture prepares synchronously here: bounce / export is Capture's second path and the host runs it at its fastest, so the plug-in has no
second chance; the background finishing thread may therefore finish the synthesis itself (`deadline` means nothing to it: there is no document
transaction to wait for and the synthesis is bounded).

The attempt cap: if background preparation returns successfully yet cannot converge to the current version (for example `ready` is never set), it
used to spin to the deadline and wait the full `OFFLINE_PREPARE_TIMEOUT`. The same version failing to match after two consecutive queuings cannot
converge, so it returns an explicit error early for the upper layer to record honestly, instead of silently freezing for 15 s. The offline path does
not care about the three-valued outcome: it wants "are the snapshots ready", answered by `wait_idle_until` plus the version comparison.

## `note_first_snapshot_attempt`

Why it no longer queues itself: the old implementation queued a first-snapshot job directly through `worker.request` from `prepare()`, while the
end of `prepare()` queues another. Both only queue and look harmless, but they made "how many times did this round queue" undecidable. Now queuing
has a single exit (`wake_prepare`), and this function only answers two questions: should this grab be noted (the backoff gate), and what was the real
cause of the previous round's failure (the reading).

The backoff gate is still needed: it reads three tables (regions -> sources -> edit_sources) to decide whether the material is there. The material may
arrive tens of milliseconds later (host authorization is asynchronous) and notifications may come several in a row; without the gate each one would walk
the three tables and repeat the same reading line on failure.

Only with the native extension: a host that renders ahead is one that bakes audio into its own cache per region before the playhead (REAPER's ARA renderer
was measured to prefetch 100% of the time). Without the native extension there is no such render path and "there must be content before the first block"
has no meaning; that side keeps the pre-change behavior instead of computing one more full synthesis elsewhere for an unused premise.

Success resets the gate: once the snapshots are complete, the next real loss should start from the shortest interval instead of inheriting the long
backoff left by the previous failure. When material has not arrived, do not count the tick as a failure: with no source PCM `prepare_job` necessarily returns
`MissingSource`; the tick is neither registered nor does it advance the backoff, since nothing has been tried.

The failure reason must be stated honestly: when the first block has no content, the only field clue is the failure reason of the previous job. The old code
wrote only "did not finish within 250 ms", a constant unrelated to the facts (only 3-8 ms was really waited, because `wait_idle_until` waits for the mailbox
being idle).

## `note_first_snapshot_miss`

It must be emitted with a rate-limit key, otherwise one failure is re-reported on every tick.

## `has_pending_render_sources`

It is judged separately: a synchronous render without source PCM necessarily ends in `MissingSource`, and that attempt is only allowed to succeed once (see
`request_first_snapshot`). The three tables are locked separately in the same order as `ara_render_input` (regions -> sources -> edit_sources), creating no new
cross-holding of locks.

## `defer_round`

Why this exit is converged into one function: `prepare_job` has seven "skip this round" branches, all written as `return Ok(())`, and the scheduler reads `Ok` as
"this version has been handled", clearing the dirty bit and letting the re-queue be blocked by itself (the first line of `requeue_dirty` is
`if !render_dirty { return; }`). So every skip cancelled the only retry. With one exit, "every early return must state its reason" becomes a checkable rule: the
only early exit is here and it always leaves a reading (`check-render-outcome.py` pins this).

Why the log is bucketed by powers of two instead of rate limited: what matters is exactly "how many times in a row did it give up". A rate-limit window is time and
would read "500 give-ups in one second" as "1 give-up per second". Bucketing compresses 1,000 give-ups into 10 lines while keeping the shape "this path keeps giving
up". The streak only accumulates for the same reason (WP-7); a new reason means a different blockage. Repeating the same reason past N times must be a WARN: the backoff
table compresses "forever 2 s" into quiet re-queues, and with Debug only it looks exactly like a normal slow render; triggering on powers of two (with key rate limiting as
a backstop) makes a really stalled shape visible at the default level too.

## `settle_round`

The round is done but yielded no new product (WP-7): clear dirty, reset the backoff and leave an edge reading. Why it is a terminal state: the repeat gate, empty input and
expected silence have all reached definite conclusions; recording them as `Deferred` would make the worker reschedule the same unchanged world forever per the backoff table
(1,885 `repeat-suppressed` lines in the field).

## `note_round_clean`

It must reset to zero, otherwise `streak` keeps accumulating across successes, and the bucketed reading would write "occasional skip" and "always skipping" as the same number.
After the reset, the next line's `streak=1` means "just started giving up again".

## `prepare_job`

Round start: the only source of `[render] published ... ms=`. It measures the wall clock from entering the decision to publish completion, including synthesis and waiting for the
transaction, which is exactly the part the user feels ("how long after drawing the curve does it sound").

Refresh own geometry first, then take the transaction (see `refresh_if_generation_changed`): this function runs on the `hfs-render-prepare` thread, the one legitimate place where "the
instance does its own work". Doing it before the transaction is a hard requirement because it contains real host calls, while the hold-time budget of `document.transaction` is P99 <= 5 ms.

The Capture mode has no ARA document and is branched before fetching the document, otherwise it would end as "document closed", which is the norm for Capture, not an error. The criterion is
"unbound + has material" rather than `mode()`: the mode is settled by `note_editor_tick`, whose only call site is the 20 ms timer of the WebView, so with the window closed there is no tick, and even
when open it waits 5 seconds after `setActive`. In a session where the host runs the plug-in as a plain insert and the user records, closes the window and plays, `mode()` stays `Undetermined`
forever, this branch never triggers, not one processed result is ever synthesized, and the arbiter falls to pass-through. `renders()` bypassed `mode()` for the same reason long ago (see its comment);
the admission side and the output side must ask the same question, or "should sound" and "not yet time" drift apart. Capture has no "model settle"; its own chain handles "material not here yet"
internally (`capture_offline_ready` re-queues), so reading `Ok(())` as "this round is handled" is honest.

`model_settled` is the top source of "no rendering at all": only `prepare_renderers` can set it true and it can itself exit early for failing to get the transaction (52 `[lock] skipped ... for
prepare_renderers` in the field). The early exit here then cleared the dirty bit, the re-queue blocked itself and nobody would set it true again, so the curve was drawn and nothing sounded. WP-6: besides
the instance's own backoff, a document-level pending flag is registered so the 20 ms tick retries `prepare_renderers` on behalf of the host thread.

The version must be of the same generation as the input: the assignment is read before `ara_render_input` and describes which assignment version the input was frozen under; reading afterwards would take
an assignment change in between as existing content. The actor may already have published this generation, so a same-version re-queue should neither fight for budget nor leave a fake failure state.

WP-15, one line answering "why render again": the readings of the five version components, whether this round renders or skips, and which component made the version change. Without this line, similar
reports could only infer "who is moving" from an 8 MiB log (the field only had one atomic reading `dirty_reason`, printed only at close). It is the previous decision (`last_decision`), not the previous
successful publish: the same version entering the decision again means the previous round was superseded / empty / silent, so this round is a retry, not "the content changed again". Two facts, two criteria
(see `published_once`): `published` = this version was computed and published (same version and the product is still there); `snapshots_ready` = both output-rate atomic pointers are non-null. Merging them into
one boolean (the old code only had the negation of the latter) cannot tell "inputs temporarily taken back" from "content changed", and they require opposite treatment. The former is expressed by
`published_once` (`revoke_snapshots` clears it); the latter still needs a pointer check, because clearing either output rate must republish (two publishers share the same PCM, clearing one is missing a tier).

The line prints only when the verdict flips: this reading runs on every decision (rate limiting suppressed it 16,670 times in a 3-hour session, i.e. 16,671 calls), and its conclusion is nearly always "skip" in steady
state; the rate limit compressed 16,671 into 41 lines, but every call still built the arguments and walked the five components; edge triggering omits the non-flips entirely and leaves "who made it start/stop rendering".
`since_publish` and `deciding` answer different questions: `deciding` compares with the previous decision (identifies "the same version decided again", `retry`); `since_publish` compares with the published version,
the real answer to "why render again". The old reading only had the former, so "normal skip after a successful publish" and "computed a round but published nothing" were both written as `retry`: of 752 decisions in the
field 376 were render, while the actually published lines were far fewer, and the two could not be told apart. A version that is already published with its product in place is the normal path, not a give-up. It differs
from `defer_round` by the conclusion: here nothing needs doing, while that path has unfinished work. It still returns `Published` (the product is really in place) and resets the "consecutive give-up" streak, otherwise a
sporadic skip after a success would inherit the previous streak.

I8, the same version rendered repeatedly means self-excitation: stop. This section must sit where rendering really happens (after the `prepared` early exit): the gate must count renders, not "how many times notified".
On trigger it returns success directly, the dirty bit is cleared by the worker, so the spin "failure -> still dirty -> re-queue -> fail again" is cut; when the version really changes next time (user edit / host re-sends
input) the gate lets it through automatically. Rounds with missing sources do not enter the repeat gate (see `RenderInput::has_unpublished_sources`): late material is neither "the same version rendered once more" nor does
it advance the version, and counting it would press down the recovery itself. Failed re-queues are still rate limited by `PrepareRetryGate`, so this does not become a spin.

Degenerate clips: an empty source window means this clip only yields silence (the I9 degradation) while it is still an existing clip in the UI. Without this reading, "a section has no sound" would be misjudged as a
render failure, while the mapping layer had in fact decided it has no readable material.

"This round has no renderable clip" is not a failure: during the few seconds when a clip is dragged the host publishes an empty model every few hundred milliseconds (`item map: attached=2 unbound=1`,
`renderer assignment regions=0`). The old code rendered that empty input into an empty snapshot and published it: `is_ready()` became true, the playback side returned 0 per sample and the whole track went silent until the next
real assignment swapped the snapshot back. It now has its own name: publish nothing, and the last good snapshot stays audible.

Admission: concurrency is decided by the host (one playback region per instance in REAPER), so "N instances awake at the same time" must be converged into "at most K full-length syntheses running at once". Without a slot it
yields for a bounded time and then renders as usual: correctness always outranks this benign metric (see `render::admission`). A timeout pass must leave a trace: it is the only evidence that the bound did not hold, and a silent
pass would make "is the concurrency really bounded" unanswerable from the log forever. The slot is returned right after rendering since publishing and logging do not need it, and the waiting time of 52 instances depends directly on
how long it is held. The document-level interleaved view is borrowed (see `render::interleaved`): when 52 instances render the same source there is one copy of the source in the process, and this render pays no budget for it.

Re-queueing must happen after leaving the lock: `prepare()` takes a chain of locks (diagnostic line, mode verdict, preparation queue). Calling it while holding `document.transaction` would make the hidden lock order "document
transaction -> any other lock" hold, and `prepare_job`'s own `Retry` would be run again immediately by the worker, which together made the "2 s x N" idle spin in the field.

What is dropped at the publish check is a snapshot already computed: rendering has finished and the world changed afterwards. Dropping it is right (stale content must not be published) but clearing the dirty bit with it is wrong,
since that round's work was wasted and nobody would come again. Accepting new parameters across tracks does not necessarily bring a new model callback, so discard and re-queue the latest job instead of leaving it empty with a fake idle.

An empty assignment is not "the content became silent": `ara_render_input` returns an empty render input when there is no assigned region, and it renders into a snapshot with `len == 0`. Publishing it has two direct
consequences: `is_ready()` becomes true (so `processed_snapshot_ready` is true too and `layered` degrades to false) and `copy_block_at` returns 0.0 per sample on that empty snapshot, so the whole track is pure silence until
the next real assignment swaps the snapshot back. The host briefly gives an empty assignment during an edit (`renderer assignment ... regions=0`), and that is the silent gap the user hears. The criterion is "the document still
has a region": with none of our own and none in the document, there is truly nothing to play and publishing the empty snapshot is honest (otherwise the previous version keeps playing after all clips are deleted); a region in
the document that is merely not assigned to us at this moment is only a bookkeeping gap, so the previous audible snapshot is kept.

Published: the first-snapshot gate resets, and the next real loss starts from the shortest interval rather than inheriting the long backoff left by a failure (the dirty bit is cleared uniformly by `prepare_job`). A positive reading
of "really published" must exist: the only trace of this path used to be `[ara] background snapshot ready` (Debug + 10 s rate limit), so "did it sound within 300 ms after drawing the curve" could only be guessed; this line is
its answer and the third of the three acceptance readings of plan section 6.3. It is edge-triggered and not rate limited because the criterion is "this version was published" while one version is published once by each of 105
instances: deduplicating by version leaves one line per user edit, whereas a time-based rate limit would read "drew five strokes, saw one line" as "published once". A per-snapshot reading that duplicated it (5,784 lines in the field)
was removed: with two readings coexisting any judgment of "how many times did it publish" had to subtract one of them first, which is the same reason the previous round misread 3,113 decisions.

The `superseded` branch used to be dead code: the old order was mark dirty -> `wake_prepare` (blocked by `prepare_inflight` whose gate was not yet returned) -> return `Ok(())` -> the scheduler clears the dirty bit -> return the
gate -> the re-queue sees the dirty bit already false and does nothing. So "the version was superseded during rendering" never retried, and that is the commonest case of "curve drawn, no sound". It now has its own outcome: the
dirty bit stays and it re-queues after 8 ms.

## `log_snapshot_integrity`

Why this reading must exist: "silent gaps during playback" has two causes that are identical sample by sample in every playback-side reading: the content itself has a hole (those frames of the snapshot are really zero) and the
playback did not read the content (read pointer out of range, zero written). The former must be fixed in the synthesis and the latter in the copy, in opposite directions. The snapshot is the only meeting point of the two paths, so the
criterion lives here: scan once on publish and write "which second, how wide" directly into the log. Normal silence is not reported: only short holes with signal >= -40 dBFS within 100 ms on both sides count; breaths between phrases,
gaps and phrase-end decays are much longer or lack a signal on one side and must not enter this reading.

Why holes are classified in two kinds: "the content already has the hole" and "the mixdown made the hole" are identical sample by sample in all playback-side readings, while the remedy is opposite: the former needs the material checked,
the latter has to be fixed in the synthesis/window mapping. The criterion is "is the same material silent at the same moment as well", which needs the source PCM, and that only lives at this layer (the render input of `prepare_job`).

`is_finite && <= floor` instead of the negation of `> floor`: comparing NaN with the floor is false on both sides. Written as `if value > FLOOR { advance } else { enter silent run }`, a non-finite sample would make the inner loop
advance by not one step, i.e. a publish that never returns (measured: a fixture with NaN hung the whole test run). The criterion must first ask "this frame is definitely zero".

Info rather than warning: those holes are identical in the source file. They are not defects but "this material is silent here by itself". The WARN `8426 frames at 138.338s` in the field (REAPER 7.8.5, 2026-12-01 01:40:39) was exactly
this: the same `Vocal-5-1.wav` has a run of 8425 digital-zero frames at 3.8245 s, and the item start differs, so the hole falls on different project seconds. Reporting it as WARN would make every investigation start from "the mixdown
wrote zeros", in exactly the opposite direction. It does not go through the rate limiter, which only passes Warn / Error: an `Info` under it would never be printed at the default level, hiding the conclusion "the material is silent here by itself"
and sending the next investigation back to "the mixdown wrote zeros"; the `else` branch of the same function is an un-limited `log::info!` and this is aligned with it. It is edge-triggered because "the material is silent here itself" is a
conclusion, not an event: within one project it holds for every snapshot (4,236 lines in 3 hours in the field); only a change of the conclusion (count or place of the holes) is new information.

Trace for the negative reading: it is the negative reading of every snapshot, always true in steady state, carrying no information. It used to hang on `emit_on_change`, whose dedup key is process level while the state carried the
per-instance `frames`: with 105 instances sharing one key, A's 8005 frames and B's 14783 frames triggered each other, so every snapshot printed a line (5,759 lines in the field, one sixth of the whole log). A negative reading needs no
dedup mechanism, only a static level check.

## `source_is_silent_across`

Criterion: take the clip covering that moment, map the project time back to the source domain by `source_start + (t - clip.start) * rate` and count zero frames on the same stretch of the source PCM. It only counts at 95% zeros or more,
leaving a 5% margin for resampling/jitter, so "the source is nearly all silent while the mixdown happens to have one non-zero sample" is not misjudged as "a hole the mixdown made". Why "not found" answers "no": `false` sends the hole into the
WARN branch. Reporting one extra suspicion is better than describing a real mixdown defect as "the material is like that".
