# binding.rs

Source: `backend/hifishifter-plugin/src/render/extension/binding.rs`

Host adapter binding for `ExtensionOwner`: attaching the native host adapter, solving
region-to-item geometry, refreshing the host inventory, and backing off when binding keeps
failing. This page holds the rationale that used to live in the source comments.

## `HostQueryStamp`

The stamp is an authorization ticket for one host query: it freezes which version of the facts
an enumeration started from. It was a four-tuple before. Two of its components are version
numbers with different scopes: `scope` is document-level (it only serves document-level cache
tokens: inventory generation, geometry cache) and `assignment` is instance-level (the only
authorization criterion). With a tuple, "which is which" depended on position, and that was
fatal: the old code used the document-level one as the authorization criterion, so an
assignment flutter of another instance revoked this instance's enumeration in progress. Named
fields make that confusion impossible to write.

## `ExtensionOwner::startup_stage`

It is `pub` because the VST3 shell is another crate (`hifishifter-vst3`). The shell holds the
`ExtensionOwner` and marks stages when the component is created; marks inside the shared layer
(ARA binding, views, ...) stay in their own modules.

## `existing_binding_raw` / `existing_binding_raw_for`

When the host repeats `bindDocumentToExtension`, the companion layer rejects the second binding
(`companion processor is already bound`). `ara_entry::bind` therefore reuses the existing
instance idempotently instead of returning null; otherwise the host thinks the plug-in is
unbound and cannot load it at all. Only the read-only pointer needed for the reuse is exposed;
the binding semantics are unchanged.

Why `_for(document)` exists: checking `is_closed()` alone misses a more common order, where the
host binds a new document first and closes the old one later. The instance is then still bound
to the old document, and `existing_binding_raw()` would hand the old document's extension
instance to the new document. The host would then call `addPlaybackRegion` on the new document
but land on the old document's observer. Callers must compare the document identity;
`existing_binding_raw()` is kept only for same-document diagnostics and tests.

## `was_bound_before`

The companion layer's "already bound" can mean two things: the host re-binds the same document
(reuse idempotently), or the host reopened the project and the same instance is asked to bind a
new document (the companion must be reset, then bound). The two must not be swapped: reuse would
hand the host the binding of a destroyed document, and reset would tear down a binding still in
use.

## `seam_summary`

The most direct quantity for "one click 0.4-0.7 s after playback start" is "how many frames the
read position jumped". Without this line the judgment relies on listening and code reasoning;
with it one reproduction answers "how many jumps, the largest one, how many host corrections".

## `assignments_snapshot` / `has_no_assignments`

`assignments` (lock and key table) is internal coordination state, so it is not a `pub` field.
The shell tests only need one reading: which regions a given slot currently claims.

## `note_restore_waiting`

`note_restore_pending` only says that a payload exists. This one answers "what are we waiting
for": timeline not published, track empty, or fade metadata not ready.

## `invalidate_host_geometry_cache`

It must be called after every write-back to the host. The early exit of
`refresh_host_geometry` is "cache token unchanged and host `GetProjectStateChangeCount`
unchanged". Item-level readings such as fade length and direction bits do not advance the
project change count, so the refresh after a write-back would hit the early exit, and the
completion gate (`HostEditReceipt`) would keep reading the pre-write geometry until the retry
budget is exhausted. It then reports "clip was edited in the host but its ARA geometry has not
caught up", and the user sees "the fade did not take effect / automatic crossfade did not run".

## `invalidate_all_host_geometry_caches`

The geometry inventory is document-level shared state. One instance writing to the host while
another instance reads the completion gate is the normal case (editor instance and playback
instance coexist). Clearing only its own cache would let the other instance answer "has the
host caught up" with the pre-write snapshot.

## `note_host_write_completed`

The single finalizer after a successful host write-back: clear the inventory sample time, clear
the geometry caches, advance the presentation generation. Every write-back path used to remember
to clear one field (`ui_inventory_stamp` or `ui_inventory_sampled_at`), while what decides
whether the completion gate can close is the geometry cache; three paths each writing their own
version all missed the same thing.

## `editor_document`

"Never bound" and "bound then closed" are different situations and need separate wording. The
former is the same no matter how often the window is reopened in Cubase (the host never takes the
ARA path); the latter means the session ended. One shared sentence would send the user toward a
remedy that is bound to fail.

## `note_host_self_report`

An empty name is not a self-report: the host giving an empty string is the same fact as not
giving anything, since we still do not know its name. Recording it would make the later report
that carries a real name be ignored.

## `host_app_name`

The order is native adapter, process-level probe, entry self-report. The first two mean the
host answered our own query; the last means the host declared who it is at the entry point. All
three are diagnostic facts, the first available wins, and the result must never be used for
branching.

## `host_view_selection`

`ExtensionState` holds its lock only while writing, and this reads a clone of an already copied
value, the same discipline as `assigned_regions()`. The host's selection notification does not
trigger `end_editing`, so it must not be sampled only on the model thread: it would stay invisible
until the next model change. The editor actor samples it once per `ensure_loaded`.

## `health_snapshot`

Startup probing used to call `get_runtime_info`, which goes through `editor_session()` plus the
actor queue. When a project was reopened, `EditorSession::new` initialization (and the former
synchronous temp-directory sweep) could far exceed the 30 s IPC timeout, and the user saw
`Backend invoke failed: plugin:get_runtime_info`. The probe only has to answer whether the session
is still there, its mode, and whether it has clips; all of that is available from atomic readings.

Allowed reads (this list is the definition of "lock-free"):

- atomics: `is_closed` / `is_bound` / `bound_once` / `mode` / `is_alive`;
- `OnceLock::get`: the capture session and the document's editor session (never created here);
- atomic readings inside the session: `clip_count` (see `EditorSession::clip_count`; maintained by
  the publish path, takes no timeline lock);
- two short locks that only wrap an `Option`/`Weak`: `self.document`, `self.host`. Inside them
  there is only `clone` / `take` / assignment, never I/O, host calls or waiting.

Never allowed: `editor.state()`, `timeline`, `render_task`, document transactions. Any of them lets
the GUI thread and the actor hit an ABBA deadlock (see the same note on `plugin_get_apply_state`).
Two cases in `render/extension/bound_tests.rs` pin this list (the probe answers immediately while
the timeline is locked, and the probe does not create a session).

## `editor_available`

The editing commands have one semantics but two sessions that can serve them: bound to ARA means
the one on the document (shared by instances of the same document); never bound means this
instance's own Capture session (see `editor_session`). The shell used `is_ara_bound` as the
criterion, so "the host gave no ARA" was read as "no editing backend", exactly the situation in
which the Capture mode must be able to edit.

Bound-then-closed is false: the session has really ended, and reporting that honestly is better
than silently degrading to Capture (same discipline as the wording in `editor_session`).

## `mode`

Both `bound_once` and the `binding_mode` atomic are consulted. `bound_once` is the existing,
test-covered reading and `binding_mode` is newer. Taking "either says ARA means ARA" makes a
missed write point of the new field degrade to the old behavior (AraOnly) rather than to Capture,
which would make a correctly bound instance record its own output.

## `note_binding_window_closed_without_ara`

The caller decides that the window is closed, not this function: the criterion is "grace period
passed after `setActive`" (see `note_editor_tick`), which needs the lock-protected `set_active_at`.
This function only writes the verdict, so the criterion exists in one place.

## `note_component_activated`

`setActive` is the closing point of the ARA binding window: the contract says binding can only
happen before it. Recording the time lets the UI timer produce a deterministic diagnosis after the
grace period, instead of making a reader compare the logs of two sessions.

## `note_editor_tick`

Why it exists: a user reported that in Cubase the window opens but every command fails, and no
log line said "the host never took the ARA path". The conclusion needed a line-by-line comparison
of a Cubase session and a REAPER session (the former has zero `queryInterface ARA hit` and zero
`document controller created`). One deterministic message makes it visible at a glance.

Why the UI timer and not a thread: the plug-in DLL can be unloaded by the host, and a detached
thread sleeping for 5 s would return into code that no longer exists. The UI timer lives as long
as the view and already runs every 20 ms.

Why the mode is settled here: this is where "grace period passed and still unbound" is decided.
`set_active_at` is only read here and in `binding_window_closed`, and the grace constant is only
used in these two places. Once the mode is settled, backend selection, capability bits and the
frontend panels flip to Capture (see `host_backend`). The verdict is written before the
report-once early return: the mode is a fact, independent of logging.

Why nothing else is maintained here: the spare buffers and the host clock used to hang off the
UI timer, which gave "closing the window stops recording" (2 spare buffers x 8 s = `NoSpare` after
24 s) and left sessions with no window nowhere to put the host position. Both now have an owner
independent of the window: the clock/synthesis queue belongs to `setupProcessing` (see the call
site of `arm_capture_rendering`) and the spare buffer belongs to the session actor (the `top_up`
call in `EditorSession::run`).

Why the message is info level: it used to be `warn` and said the host runs the plug-in as a plain
insert effect, steering the user to "insert from the ARA entry". A plain insert is now a
supported mode (Capture path: audio is captured from the input bus, aligned to the plug-in
timeline by project time, processed and output). So it is no longer an error but a mode note.

## `binding_window_closed`

The UI timer only runs once the WebView is up, while bootstrap (`hostKind` / `captureCaps`) and
the editor session read the mode before that. "The moment the window opens" would always read
`Undetermined`, `host_backend()` would fall back to ARA-only, and everything on the frontend that
branches on the mode (panels, probing) would be wrong for the first 5 seconds. The verdict must be
computable on demand, not only inside a timer.

## `resolve_binding_mode`

Reading `set_active_at` takes a lock, so it must never run on the audio thread; the audio thread
only reads the atomic verdict behind `mode()`.

## `rebind_host_adapter`

`bind_host_adapter` requires `host_query_stamp()` to succeed when a document is already bound.
Right after a project loads and before the model is published it necessarily fails, so the adapter
would never be created. The host may also call `setActive` on another thread, so the old adapter's
thread affinity no longer holds. The forced variant only requires the component to be open: the
host interface belongs to the component, not to the document, and can be rebuilt at any stage.

## `native_adapter_unavailable`

The VST3 shell only needs this boolean at `setActive`; exposing the [`NativeHost`] type would
promote the whole REAPER module to shell-visible API (`render/extension/session.rs::native_host`
stays `pub(crate)`).

## `host_query_stamp` / `try_host_query_stamp`

There are two ways to take a stamp and the call site declares its intent: commands and write-back
paths use `host_query_stamp` (may wait for a transaction of about 20 ms); periodic ticks use
`try_host_query_stamp` (skip the tick when busy). The old code expressed this with a thread-local
switch, so the same function had different semantics at different call sites and a missed marking
degraded into blocking. Now "wait or not" is in the function name.

The view timer is a 20 ms readout channel. Parking on this lock would not stall the host but would
stop the whole clock / geometry / inventory channel, and the only symptom is "the UI does not
move", with no reading pointing at the cause. When the lock is unavailable the tick is skipped and
the next one retries.

## `host_query_stamp_with`

The silent early exit when no editor document exists must leave a trace: it is the first line
shared by enumeration, geometry refresh and foreground self-healing. It used to write nothing, so
"after reopening a project the UI stays on waiting for host audio" and "the host gave no native
extension" looked identical in the log (T6).

Capture instances are not reported: they never have an ARA document, which is a mode, not a fault.
The line used to be reported every 10 seconds and a 40-minute field log had 480 of them, drowning
the real errors. `was_bound_before` is checked as well because `mode()` only settles to Capture
after the grace period, while this path runs once at the moment of activation (through
`component_activated` -> `resume_resync` in the shared lifecycle entry). With only `mode()`, every
plain insert would leave a "no document" warning at activation. Only instances that were bound and
later lost the document need this diagnostic.

The stamp only freezes four version components but runs on the host thread: blocking on a
background transaction would make the lock holder's next "post to the host thread and wait in
place" never finish. `host_query_transaction` decides whether to wait based on whether the thread
is the host thread; the tick path (`wait == false`) never waits on any thread.

`ara.stamp.no-assignment` has its own key: an empty `assignments` was the most suspicious silent
early exit of symptoms two and three (see the rebind branch of `bind_to_document`). Counting it
separately from "document closed" lets a real-machine log point at it directly.

The transaction guard borrows `document`; it is dropped before `document` is moved into the stamp.
The three version components are already read inside the transaction, so the order does not
change the semantics.

## `assignment_revision`

It is `pub(crate)` rather than `pub(super)` because its readers are not limited to the extension
layer: the automatic apply path in `render::document` must record this version in the same step
that freezes the inputs, so that the published snapshot and the "prepared" version are of the same
generation (see `record_prepared`).

## `host_query_authorized`

The criterion is four atomic reads:

1. the instance is open and the document is alive;
2. the document slot still points at the same document (a rebind makes it another one);
3. the document model generation is unchanged;
4. this instance's assignment version is unchanged.

Why the fourth moved from "document scope version" to "this instance's assignment version": the
old code compared `document.scope_revision`, a document-level counter advanced by any instance's
assignment change on that document. REAPER builds one instance per playback region, so "instance
A's assignment flutter" revoked "instance B's host enumeration in progress" (`checked()` judged
`host query authorization revoked by reentry`), so all of B's `read_take` calls failed, the
inventory became an empty table and an out-of-range panic followed. That chain was the main
trigger of the crash.

Why the comparison of `host_assigned_regions(document)` could be removed: it took a lock and
compared in O(n), while the fact it answers is fully covered by `assignment_revision`: every write
point of `assignments` (observer insert, clear on rebind and close) advances the same counter, and
the version in the stamp is read in the same short transaction as `keys`. Every item on the
enumeration hot path asks for authorization once, so dropping the O(n) leaves four atomic reads.

Why it takes no transaction: the only use of the transaction had been keep-alive, and
`HostQueryStamp::document` is already an `Arc<DocumentSession>`, so liveness is guaranteed by the
reference count. The lock's actual effect was that every take field read on the host thread
blocked on the document transaction, while its holder (the session actor) was waiting for the host
thread to pump messages. The field shape of pasting 52 items was `marshal timeout
kind=hfs-embedded-editor` plus the user-visible "host stuck for a long time". Four atomic reads
plus `Arc::ptr_eq` are the complete criterion.

## `assigned_scope`

This is the single criterion in the whole repo for "which regions this instance should see this
round" (T1). It had to be converged into one function: there were two separately written
implementations, `host_assigned_regions` (entry of inventory / geometry / transport; round 17
added a document-level derivation fallback to it) and `assigned_regions` (entry of the timeline
and the render input; no fallback). In the same tick they gave contradictory verdicts: geometry
refresh said "I know this item" while the workspace projection said "this region is not yours", so
the UI showed items and tracks but clips without content.

Three disciplines:

1. Filter key by key, never void the whole batch: the host re-sends the keys of an already
   destroyed parent segment during one split (see the comment of `workspace_scope_locked`), and a
   whole-batch `resolve` would let one stale key turn the entire workspace empty.
2. An empty set must distinguish "the host gave nothing" from "the host gave an empty one": the
   former falls back to the document level, only the latter is truly empty.
3. Unavailability is not an error: return an `AssignedScope` (with its source) and let the caller
   decide how to present it.

`allow_document_derived` is a parameter and not a constant because only callers with union
semantics may derive: `workspace_scope_locked` is already "the union of all owners of this
document", and one REAPER ARA document hosts instances of several tracks, so the derived union is
what it wants. Render inputs must not derive: every instance may only render its own assignment,
otherwise the same audio would be rendered twice. With `role == None` the union of all roles is
taken (enumeration/geometry paths serve the whole track); with `Some(bits)` only that role is taken
(render path: a playback instance only renders its own share).

Derivation only happens when both the region keys and the sequences are empty: once the host gave
any hint, it wins. Derivation fills in "not told yet", it never overrides "told empty". Unknown
sequences are skipped rather than failed: the host creating the sequence before the region is the
normal order, and in between the key is necessarily absent (a `ok_or(...)?` used to fail the whole
scope).

Per-key filtering: `resolve` is all-or-nothing and one bad key makes the whole call `Err`. The
write path (assignment observer) already uses per-key `owner_of`; the read path must use the same
caliber, or the same split gives different verdicts in two places.

## `host_assigned_regions`

Enumeration, geometry and transport are all reads. They may accept document-level derivation (see
`assigned_scope`) but must never fail as a whole because of one stale key.

## `host_geometry`

The identity on this path comes from the host's direct parent take, which is strong evidence, so
it only holds when there is exactly one region. Multi-region owners (FX on a folder track) go
through `host_geometries`, where there is no direct parent and only unique geometry matching is
possible.

## `host_geometries`

Why it must not fall back to "take the first": every later host write-back locates its object
through the region -> item edge. Using one take's geometry to stand for the whole group would bind
an item GUID to the wrong region, and move / split / fade / volume could all land on another item.
So each region is matched uniquely, unmatched regions stay unbound, and the log reports the number
of unbound ones. The candidate items share their source with the GUI inventory (the FX's own track
plus all descendant tracks of the folder) and are obtained under the existing `ui_folder_tracks`
discipline of thread, authorization and budget.

Step 1, verify before enumerating (WP-9 / RC-9): the work below is "enumerate the whole track tree
and match each region uniquely", on the host thread and O(item x region) host calls, while its
conclusion rarely changes (the user did nothing, the UI is just polling at 10 Hz). Once a binding
holds, whether it still holds can be answered from local facts (inventory + region table) with no
host call at all.

Step 2, backoff gate: "this region cannot be bound in this project" is often a structural
verdict (FX on a folder parent track versus all items in the folder, regions of a looped
extension). Without backoff it is a whole-project enumeration that never converges, every round on
the host thread; that was one of the amplifiers of "host stuck for a long time" on batch
paste/delete.

Step 3, solve from the published inventory first, enumerate per owner only if that fails (WP-6 /
RC-6): the document-level settle (`refresh_ui_inventory_inner`) already enumerated the whole track
tree into `ui_tracks`, and a binding only needs "the playback interval of each item", which is
pure data with no pointers or instance ownership. As candidates it gives the same geometry as a
fresh enumeration, only one beat older (20-120 ms). The inventory may lag the region table (just
pasted, just undone); matching then fails while a fresh enumeration succeeds, and falling back is
much better than showing the user a false "waiting for the host".

Candidates narrowed by placement: `ui_scope` returns only the bound take's items for take FX, and
for track FX it still returns "this track + folder descendants + self-created". Scanning the folder
unconditionally let take FX bind, by geometry, to a same-position sibling item (two tracks in a
folder each holding a clip at the same time is common), and every later move / split / fade was
written to another item.

An incomplete candidate set must not be used for binding: one item missing makes some region
unmatched (or matched to a same-position sibling), and the binding result is then written back to
the host. It is treated as "postponed": report a retryable error and enumerate again next round
(within 100 ms).

Dedup removed: there used to be a "an item can be claimed by only one region" dedup. It assumes
regions and items are one to one, but REAPER gives one region per loop cycle for a looped item.
The dedup kept only the first, the other regions were neither in `region_items` nor authorized,
and the user saw "the extra clip cannot be dragged" and, after reopening the project, the correct
clip still muted. Now one item legitimately owns N regions, all registered in `region_items`.
Uniqueness is guaranteed by the binding criterion itself (the minimal span and discard-on-ambiguity
of `unique_geometry_for_region`) instead of dedup after the fact.

The readout is printed once and only when it changes (see `report_binding`). This place used to
emit two unconditional logs (INFO + WARN) which, on a folder parent track, replayed 16,769 times
in 35 minutes at 10 Hz.

When nothing is bound this round, a failure is recorded (backoff starts from the second one). The
backoff decision is made at that moment: from then on we stop re-solving every round and wait for
the host to complete the facts, so the error returned to the caller must agree with that state;
otherwise the UI keeps showing "this area matches no clip" while the plug-in has already stopped
and is waiting.

## `solve_from_published_inventory`

Candidates: this instance's host track plus its folder descendants, item for item the same set that
`ui_scope` gives for track FX. Take FX does not take this path: the document inventory is the union
of all instances, while a take instance can only see its own take, and using the union would bind
it by geometry to a same-position sibling item (the cause of "move/split written onto someone
else"). The inventory must be complete: in an incomplete inventory "that item is missing" is not
evidence of deletion, and running `unique_geometry_for_region` on it would record an enumeration
flutter as "this region has no host item".

## `verify_cached_bindings`

Two criteria, both required: the item this region was last bound to is still in the document
inventory (refreshed by the document-level settle, not by a glance during this round's enumeration)
and that item's playback interval still contains the region's interval (same epsilon as the binding
criterion, see `region_still_inside_item`).

With an incomplete inventory verification must give up and not fail: absence in an incomplete
inventory is not evidence of deletion (same discipline as RC-11 / `orphan_within_grace`).
Returning `None` makes the caller run one real solve; if that fails it records only one failure,
and an enumeration flutter is never written down as "the user deleted this item".

Item GUIDs are unique within one inventory (guaranteed by the host), so a borrowed "guid ->
geometry" table is built instead of cloning the whole inventory (O(item) geometry copies, not cheap
at 10 Hz x 53 instances).

## `report_binding_readout`

Deduplicated by "conclusion" and not by counters: `verified` / `re-solved` grow every round, so
putting them in the fingerprint would print a line every round (10 Hz x 53 instances). The
fingerprint holds only the conclusion (bound count, awaiting or not, consecutive failures); the
counters are printed with that line for reference.

## `report_binding`

Why dedup: see [`BindingReport`]; "2 regions against 1 candidate" on a folder parent track is a
structural mismatch that does not heal within 100 ms, and an unconditional log would replay with the
UI timer forever. Why the rate limit as well: the fingerprint is change detection and the limiter
is a cap on the change rate. Together they cover two failure modes: a fingerprint that contains a
drifting field (change detection fails, the limiter holds), and a reading that flips between two
values at high frequency (change detection is true every time, the limiter holds; the key contains
the fingerprint so each value counts separately). The worst case is one line per 10 seconds.

## `assigned_region_ranges`

The placement disambiguation asks "do these regions all fall inside the item of the take at
`parent(2)`". That is a geometry question and keys cannot answer it, hence ranges.

## `binding_report_is_new`

Kept separate from the output: the dedup logic is the core of the fix (it decides whether the log
flood comes back) and must be assertable without a log backend, the same technique as
`log_limiter::limited_decision`. When everything is bound, the fingerprint is also cleared so the
next real failure is always printed (otherwise "failure -> success -> same failure" would swallow
the second line).

## `enumeration_interval`

Absolute tiers instead of multiplication, so that the worst case "how often do we enumerate" is
visible at a glance. The multiplicative form (100 ms x 2^n) crosses the 4 s cap for large n and
needs another clamp; a lookup table is simpler.

## `note_geometry_outcome`

Authorization revoked / document closed / extension interface gone are state changes, not
structural problems; backing off for them would only slow recovery, and they do not replay at
10 Hz anyway. When the host geometry revision changed (the user really edited the project), the
backoff returns to full speed and this attempt does not count. It does not add 1 there either:
that would put the first retry after an edit on the 250 ms tier instead of 100 ms, and backoff must
not cost responsiveness.

## `host_geometries_locked`

It returns the bindings of the regions that are currently assigned and no longer requires "exactly
one": FX on a folder track are assigned a whole group of regions, and requiring uniqueness would
silently void the whole projection chain (fade / mute / item identity). Only the part on which the
region set and the cache agree is returned.

## `host_geometry_readout`

It must share its source with `host_geometries_locked`: both answer two questions about the same
cache ("which bindings exist" and "has it been solved, how many do not match"). With two independent
paths, an empty entry list gets read as "does not match", an error only visible in the field. That
was the cause of the false "regions assigned by the host do not match the clip" after an undo in
the host: the reading came from a fingerprint that serves log dedup, which the single-region path
never refreshes.

`None` = no usable solve this time (stale cache / never solved / host not authorized / solve failed).
The "mismatch" verdict does not hold then; callers must fall back to "still waiting" instead of
asserting a fault.

## `cached_geometry`

The readout and the entries must come from the same fetch under the same guards. Two separately
evolving fetch functions are the source of self-contradictions such as "the readout says mismatch,
the entries say everything is bound".

## `host_audio_status`

It is a read-only snapshot and triggers no host call, the same discipline as
`host_geometries_locked`: the caller is already inside a transaction and must not enumerate the
host again. Without a document there are no verifiable host facts for this state, so it gives
"nothing to complain about" rather than reusing the previous document's verdict, which would make
the first frame of a new document read the previous project's fault.

## `publish_host_audio_status`

It must be an independent path without early exits. The reading used to be a side effect of the
inventory enumeration, which exits early when the inventory is unchanged, so the field computed
the answer every second and threw it away every second (see the note on `host_audio` in
`DocumentSession`). It runs every tick and not on demand because "the reading changed" is driven by
the host's asynchronous callbacks (region assignment, geometry solve, model settle), which do not
tell us when they are done; recomputing each tick (a few dozen hash lookups) is much cheaper than
guessing when to recompute.

The log line is only printed when the conclusion changes: it is a state reading, not an event.
Inserting 52 instances reaches here every round while the conclusion does not move until the host
grants PCM. It used to be a per-round `info!`, so the field first showed 52 lines of "all waiting",
a normal loading window that read like 52 faults. The facts are printed together because "why this
state" used to require reading the source; with `assigned/bound/instances/solve` one line shows
which step has not finished.

When the watchdog fires it is reported once: the downgrade itself is done in `publish_host_audio`,
and this only leaves a traceable line in the log; otherwise "the progress bar is stuck at 7/52" is
only known to the UI.

The instance's own solve readout is logged separately: the document-level reading answers "how many
bindings does this project have", not "how many did I solve". On a folder parent track or take FX
the two numbers diverge, which is exactly the field shape of "other instances are fine, mine is
blank".

## `host_clock`

This is the only source. `EditorSession::host_clock` once wrote the same branch itself; the two
copies evolved separately and "which clock does Capture mode read" had two answers, an error that
only shows in Capture and is hardest to find. The Capture branch now only exists here.

## `transport_reading`

The key-relay yield decision needs it: "did the host move after the delivery" can only be observed
by watching `kPlaying` flip, and without a reading any decision is a guess. `None` tells the caller
"this time it cannot be verified" instead of treating a fake `false` as "the host did not take it".

## `refresh_host_transport`

The reading must be published synchronously: write-back callers (import / split / clipboard) read
it right away, and the inner chain has a dozen early exits, so publishing here keeps any of them
from swallowing it.

## `resume_resync`

The timer may have stalled in the background; after returning, the first tick would still hit the
"token unchanged + sampled within 1 s" early exit, and `ui_tracks` and `region_items` could be the
pre-suspend snapshot. So it clears the sample time, forces one full enumeration and makes every
renderer re-queue its snapshot, so the user does not need another edit after switching back.

It only notifies and does not fan out `prepare`: this call chain is on the 20 ms view tick, going
through all instances to `prepare` is O(N) deliveries and every old `prepare` carried a wait
budget. Now each instance decides for itself (the version gate sits in its own transaction).

## `note_instance_activated`

`setActive` is a host callback, and synchronous per-instance enumeration during a batch paste would
be O(N^2). It only clears the sample time, sets the document-level pending flag and registers a
structure change; the next tick of the structure gate does the enumeration and the notification
once.

## `refresh_host_transport_tick`

Why the clock and enumeration are throttled separately: the timer runs at 20 ms (50 Hz). The
playback cursor has to keep up (`host.sample` is cheap), but even with generation caching, the
geometry/inventory enumeration pays `GetProjectStateChangeCount` and several other host calls per
tick and also competes with the actor/render thread for the same document transaction. When the
host really changed, the next throttle point catches it (within 100 ms), which the user cannot
perceive.

Why the interval is dynamic: consecutive structural binding failures ("2 regions against 1
candidate" on a folder parent track) do not heal within 100 ms yet would fully enumerate the host
project at that rate. Backoff reduces such never-succeeding retries to once per 4 seconds, and the
interval returns to 100 ms as soon as the host geometry generation changes.

Why the throttle is not inside `refresh_host_transport` itself: write-back paths (import / split /
clipboard) and tests depend on it fetching the new geometry synchronously; throttling there would
turn "read the new value right after writing" into "look again later". So the throttle belongs to
the timer only.

Leader only: this path clears the document-level sample time, enumerates the host project and
requests assembly. Running it on each of 53 instances was the core amplifier of the "batch paste
freezes" round (see `routing::live_document_leaders`). The assertion only pins "the call site is
wrong" and does not change behavior.

Content invalidation fallback: `end_editing` settles once, but there are paths where the callback
does not occur inside an editing session (project load, bulk operations where the host does not
call `beginEditing`). The timer is the only tick that still runs, and a single `swap` is enough
because it only invalidates when the counter is non-zero.

The bypass reading goes before the enumeration: it decides whether this edit has to be
synthesized, and the enumeration may be backing off; both are needed in the same tick, but only the
bypass has the "user just pressed it" timeliness.

T5, local signal for foreground return: the editor window is `WS_CHILD` and receives no
`WM_ACTIVATEAPP`, while the only call site of `resume_resync()` is `setActive(true)`, which the host
does not resend when window focus changes. So "background -> foreground" had no entry point. The
timer's own interval fills it in: after a 20 ms timer has been suspended or throttled, the gap
between the first tick after resuming and the previous one is much larger than one period. It
needs no host cooperation and does not change the threading model. The log line is debug level and
must be rate limited: foreground/background switching is the norm (window loses focus, the host
throttles), every instance's timer "resumes" on its own, and with 52 instances it would be dozens of
lines per second, describing a heartbeat and not an event. The limit only applies to the message;
the resync still runs every time.

T4, self-healing before gating: the first line of `refresh_host_transport_inner` is the early exit
of `host_query_stamp()`, and the self-healing used to be written after it. Exactly when a project is
reopened or `assignments` is empty, no stamp can be obtained, so the scenario that most needs
self-healing ran none of it and was completely silent (the direct reason for "round 16 added
self-healing and it still reproduced"). "How long since we last sampled successfully" needs no
authorization: it is a clock fact on our side. Separating "record the need" from "perform the
action" lets the later enumeration still be stopped by the original gating (correct) while the need
for recovery was already recorded and runs when a stamp is next available.

T-R4: when the host timer is not attached, every host call from a non-host thread waits a full
250 ms before the circuit breaker opens, and a cursor that does not follow and an inventory that
does not refresh all look like that. The view timer is the only tick that still runs, so it
re-attaches it (`ensure_host_timer` has its own 5 s backoff and is idempotent). The missing-timer
warning is rate limited to at most one line in steady state.

T23: the view timer is the only tick that still runs when the host no longer calls back, so the
settle request is raised here.

The trailing point of the document inventory coalescing window: ARA callbacks only register
requests and the real enumeration happens here, so the 52 `endEditing` calls of a batch paste
collapse into one full enumeration.

The only render-retry tick: see `service_render_retries`. Every "not computed this round" from
`prepare_job` must be honored here, otherwise that version is never published (the user sees "the
parameter line is drawn but sometimes there is no sound at all"). It only reads atomics, one read
per instance in steady state.

The reading's only exit: the two chains above have a dozen early exits each, and "the reading
changed" must not exit with them; it is the screen on which the user sees "stuck on waiting for host
audio". It goes last because it reads `ui_tracks` / `region_items`, which those chains just updated.

The undo-log tick: the host undo cursor can only be read on the host thread; this tick is the host
thread (REAPER's timer callback) or the view thread, and both paths converge here. With no pending
work it only reads the cursor once.

## `refresh_playback_facts_tick`

Only bypass is sampled: transport, geometry, inventory and assembly are document-level facts, and
53 instances each computing them is no more accurate and only keeps the host main thread busy.
Bypass is the one exception: REAPER gives each playback region its own FX instance and the bypass
state differs per instance. Throttled to 750 ms: it only needs the timeliness of "the user pressed
bypass" (far below human perception) and each sample is a host call. Together with the 100 ms gate
inside `poll_host_bypass` it is one sample per instance per 750 ms in steady state.

The audio-thread readings land here: the pass summary and the bypass sample are both "read an
atomic once per tick", and one of them used to be on the realtime thread (see
`report_capture_passes`). It goes before the bypass throttle so the pass summary gets a chance to be
written even when the bypass reading is fresh.

## `request_settle_if_overdue`

Why it exists: `ready` returning to true depends only on four host-initiated entry points. If the
host calls `beginEditing` and never settles, or accumulates model changes and no longer calls
`notifyModelUpdates`, the plug-in stays unready forever and the user's only way out is to delete the
plug-in and add it again.

The function only sets two atomics on the document; the actual settle is executed by the ARA
controller at its next callback (see `ControllerAdapter::service_forced_settle`). The bridge's
`PluginRuntime` is not `Send`/`Sync` and calling it directly from this thread is undefined behavior.
`try_lock` is used because the audio thread calls it too; if the document slot is not available the
tick is skipped, the next block (10 ms later) comes again, and the grace period is in seconds, so
missing a tick has no effect.

## `heal_stale_inventory_stamp`

It does not take `host_query_stamp`: that path fails when there is no document, no assignment or the
owner is closed, and those three are the typical shape of "the UI does not refresh after resuming
from the background". Clock maintenance must not depend on them.

## `refresh_host_transport_inner`

Clock publishing is no longer gated by the geometry authorization. `host_query_stamp()` answers
"can this inventory/geometry be queried now", while the clock only needs "where is the host and is it
playing". Binding them together meant that without a document / assignment / right after the
instance closed no stamp was available, nothing was published, `host_is_fresh()` became false after
150 ms, and the cursor fell back to the audio block reading. An editor instance does not process
audio, so those values stay `(0,false)` and the user saw "the cursor freezes for a while after
jumping into place". Now the clock is sampled and published first (the authorization criterion is
still used when a stamp exists, because sampling is a host call), and the stamp then decides whether
the inventory refresh below continues.

Without a stamp is exactly the moment the clock matters most: the host is playing and the plug-in has
not yet grown its arms. Then it samples directly when the native host is available; sampling is a
read-only query and a failure only means no reading.

The authorization closure must really ask for authorization. `sample` passes the closure 3 to 6 times
per call (`checked` asks before and after each host call). The old code wrote `|| stamp.is_none()`,
which is constantly false whenever a document exists, so in ARA mode `publish_host` never ran, the
cursor froze forever and nothing was logged. The closure now only does atomic reads and weak liveness
checks and does not enumerate host bindings: at 50 Hz that would stretch a 20 ms heartbeat to 200 ms
while correctness only needs "this stamp is still valid". The two layers each own their scope:
`sample_allowed` judges the three document-level criteria (alive / revision / scope) and this
instance's assignment version is the fourth. Sampling is itself a host call, so after a hidden getter
reentrantly changes this instance's assignment, the reading must not be used.

`host_clock` and not `self.clock`: under ARA they happen to be the same `Arc` (see
`bind_to_document`), but the read path goes through the document clock
(`EditorSession::host_clock`); keeping the lookup in one place keeps the two answers from drifting.

Foreground resume does not depend on `setActive`: the timer may stall in the background. When no
successful sample happened for more than one refresh period, a full enumeration is forced (clear the
sample time so `refresh_ui_inventory` skips the "token unchanged" early exit) and the instance-level
throttle is skipped.

Write-back paths (`throttled == false`: import / split / clipboard) read the new geometry right away,
so they bypass the failure backoff (still subject to single-flight). The inventory is one input of the
assembly (see `DocumentSession::assembly_dirty`): when it changes, re-assembly is required, otherwise
newly appeared items can only show up as source-less placeholders, which was the
"pasted clips keep waiting for host audio" symptom.

## `refresh_ui_inventory`

Three entry points exist because callers fall in three classes with different semantics:

- write-back paths and tests need to see new geometry synchronously (import / split / clipboard /
  write-back target resolution): they use `refresh_ui_inventory()`, ignoring the failure backoff but
  still bound by single-flight;
- every per-item / per-instance host callback (`endEditing`, binding, assignment) only calls
  `mark_inventory_dirty()`: register once, do nothing;
- the heartbeat goes through `service_structure_settle()`, where the document-level coalescing window
  decides when to enumerate: one batch of changes produces only one full run of work.

## `mark_structure_change`

`endEditing` / `bindDocumentToExtension` / region assignment callbacks all run synchronously on the host
main thread, and one settle is O(owner x item) host calls. Settling per item while pasting 52 clips
magnifies one user action into 52 whole-project scans; in the field, 105 instance callbacks within 5
seconds kept the host thread busy for 3 to 6 seconds.

## `service_structure_settle`

Settling walks the whole track tree, rebinds all regions and rebuilds the whole timeline. It used to be
scattered over `endEditing` / `bindDocumentToExtension` / assignment callbacks, so the cost was
proportional to how often the host called back instead of how often things changed. Now all
registrations converge here and the coalescing window of `StructureGate` decides when to run. The debug
line answers "how many requests did this storm merge and how many real rebuilds": without it "why is it
slow" and "why did it not update" look identical in the log (a pile of per-instance lifecycle lines).

WP-6: a batch `setActive` only registered resync requests; they are merged into a single notification
that makes every instance re-decide, by `HostResync`, whether to re-queue.

## `refresh_ui_inventory_inner`

Single-flight: one enumeration covers the union of all owners' scopes, so only one is allowed per
document at a time. Latecomers reuse the earlier result instead of trampling each other's
authorization criteria and both judging "incomplete".

Backoff: no retry within 250 ms to 2 s after a round aborted midway. "Failure -> clear sample time ->
retry immediately on the next tick" was the cause of 185 `inventory.aborted` lines in the field.

Completeness: `inventory_incomplete` is set only when enumeration really starts and cleared only when
it runs to the end successfully. The presentation layer uses it to decide whether "absent from the
inventory" may be treated as "the host deleted it". The timing is the weak point of the whole
mechanism: this function has a dozen early returns (unauthorized, token unchanged, no native extension,
...), and each of them means "nothing happened this round", not "enumeration did not finish". The flag
used to be written first, so any early exit left it false, and early exits are the vast majority of
rounds in steady state; then `inventory_is_complete()` was almost always false, the deletion evidence
"it is not in the inventory" never held, and orphan clips stayed on the canvas forever ("gone in the
host, still in the plug-in"). Now early exits leave the flag alone (keeping the previous verdict) and it
is only set false right before the enumeration loop.

No native extension is the normal form of an ARA-only host (Studio One / Cubase / Nuendo / Logic ...),
not "unsupported": the timeline has content, audio plays and parameters can be edited; only the
clip-geometry write-back is read-only and that is gated by capability bits (`HostCapabilities`) with no
banner. An "unrecognized host" state used to be distinguished from it with a ternary whose `ara_only`
branch was constantly true: `bind_host_adapter` only stores `Some(Native)` or `None` and `host_backend()`
maps `None` to `AraOnly`. That state never had a producer, and its text ("this host is not supported
yet / the timeline will be empty") was false for every host that can reach the editor. A host that
provides neither native extension nor ARA never has a document, and the plug-in reports the terminal
`ARA_NOT_BOUND` error instead of showing "blank timeline + a banner pointing the wrong way". So no
host-support hint is produced here; the reading is produced by `publish_host_audio_status` every tick
(it lands on `Ready` because there is no host item inventory, see the first branch of
`classify_host_audio`).

ARA-only must also advance `render_epoch`: a missing native extension does not mean "no render input",
since the ARA model itself gives time stretch and content fades (the three ARA fields of
`RenderItemFacts`). The function used to return directly, so `render_facts` was never updated,
`render_epoch` never advanced, and the plug-in kept rendering with stale settings after the host
changed those two things on the ARA side (a silent correctness bug). ARA cannot give direction / loop /
channels (see `ara::mapping::LOST_FIELDS`), so only ARA-provided fields are registered and no native
facts are pretended.

Early exit requires the token to be equal and the last full sample to be younger than
`FACTS_REFRESH_INTERVAL`. Looking only at the token misses take/item-level fact changes (reverse /
channel mode), because the host does not necessarily advance `GetProjectStateChangeCount` for them,
which kept `render_facts` from updating: the second layer of "after reversing, the waveform changed but
the sound did not" (see `ui_inventory_sampled_at` and `FACTS_REFRESH_INTERVAL`). "Nothing was done this
round" must be readable too (WP-6), otherwise "why is a batch paste slow" and "why did nothing update
after the paste" look the same in the log.

A forced re-sample (token unchanged, sample only expired) with unchanged facts must not publish, bump
`ui_geometry_revision` or invalidate rendering: a fallback sample must have no side effects, otherwise an
idle project gets stirred by 1 Hz fake changes and the frontend redraws repeatedly.

Known owner: `known_owner` holds the host track identities published last round (`ui_tracks[guid].id` ->
its guid and parent track). A host track may only learn an id that nobody occupies; the parent is kept so
that sibling tracks in the same folder are recognised: one instance handles them and they share a
parameter root, so occupying each other is normal.

`bound_items`: the inner loop used to fetch `host_geometries_locked` (clone the whole binding + rebuild
the key set) again for every (owner x track) pair. With take FX, 53 instances share the same track, so in
one enumeration the same 53 bindings were cloned 53 x 53 times. An item -> region key table is built once
and each track only does lookups. "First owner wins" matches the old behavior: the old code found the first
hit per owner and `break`, in the order of `renderer_owners()`; `or_insert` keeps the same first-come
winner.

The folder depth of this instance's track is read before the `seen` dedup: this instance may not be the
first owner processed this round, and dedup would skip it.

Take FX is the exception to "a parent already enumerated implies its descendants": each take instance's
inventory only contains its own take's items, two instances on the same track share the track GUID but
differ in content, and skipping by track would make the second instance's clips vanish entirely (see the
merge by GUID below).

The scope for FX on a folder track includes the descendants, because the folder track itself usually has
no item and the whole group would be "invisible" in the plug-in (ARA has no folder concept; it can only
come from the host inventory). The placement must be evaluated before enumerating: the inventory scope
and capability bits both derive from it, it is the only source of "who is the host object this round",
and a stale value would make a take instance enumerate the whole track. Enumeration failure means this
round is incomplete: only "this instance is already closed" counts as "it has no inventory" (a normal
retirement, skip it); any other failure (authorization lost mid-enumeration, host API unreadable, invalid
pointer) means what was obtained this round cannot be trusted, and publishing it would write a flutter as
a real deletion (see I11).

I11, an incomplete enumeration voids the whole round: one take that cannot be read only degrades that one
item (I4), but "an inventory missing one item" and "the user really deleted one" have the same shape in a
content comparison. Publishing the former would describe an authorization flutter as a real deletion: the
assembly loses a clip, `clip_ids` changes, the document generation advances, all 53 instances re-render
one round and the clip flashes in the UI (three occurrences in the field). The whole round is now
dropped: `ui_tracks` is not published, the geometry generation is not advanced, the assembly is untouched.
`inventory_incomplete` stays true ("this round was not fully read" is a fact), and the scheduler backs off
(250 ms -> 2 s) and keeps `dirty` (a failure does not mean nothing changed). The earlier approach of
clearing the sample time so the next tick retries immediately was the source of the self-excitation.

Take FX instances do not take part in per-track dedup: each take instance's inventory contains only its
own take's items and two instances on one track share the track GUID with different content; skipping by
GUID made "after pasting 52 items the inventory had only 97 entries", and the dedup ate the rest. They also
must not register in `seen`, which doubles as evidence that "this track was enumerated in full"; letting
them register would block the later truly complete track instance, and the clip count would then depend on
who was traversed first, i.e. registration order. They merge by `item_id` below and duplicate items are
merged in place.

Lock order follows `document.rs`: `timeline`(2) before `clip_ids`(4). It was reversed here once, coexisting
with the correct order in `session.rs::analysis_timeline` and forming a real deadlock window. The model
identity a host track can learn from a clip is looked up in `bound_items`, with semantics identical to the
old implementation (the first item bound by a region decides the track identity); `claimed_items` is now
counted once per item, while the old code counted an item twice when two owners bound it, so `claimed_items`
could exceed `item_count`.

Identity is learned once and never stolen: this used to be an unconditional `track.id = clip.track_id`.
After the host dragged an item from track 1 to track 2, track 2 learned track 1's model id from that clip,
two host tracks in `ui_tracks` shared one identity, and `present_host_inventory` faithfully merged them
into one ("two tracks fold into one" as reported). The identity is the key of the parameter root, so once it
is stolen, track 1's curves hang on track 2. Now an already learned track is never re-learned (`ui_tracks`
remembers it), and the first learning must not pick an id already occupied by another host track; if it
cannot learn, it keeps its own host identity: better an extra empty track than two tracks merged into one.

Merging by GUID instead of overwriting: with take FX one track may have several instances, each with an
inventory of only its own take's items; overwriting would let the later instance push the earlier one's
clips out. With track FX the two inventories are identical, and merging is a no-op. When the same item is
enumerated by both kinds of instance, the track-FX entry's write-back target is the active take and the
take-FX entry points at the take the instance bound: the latter is more specific and is kept; the reverse
would point the write-back at someone else's take.

The classification is not done here: the host audio reading is produced every tick by
`publish_host_audio_status`, independent of whether this function exits early. It used to be computed and
written here, so the "inventory unchanged => early exit" threw the verdict away and the UI stayed on
"waiting for host audio" forever (see WP-1). This function's only contribution is the folder depth read
this round (an instance fact, read once per round; without caching the host would have to be asked every
tick).

Sampled host facts: two sources, the native extension (direction / loop source / channel mode, which ARA
cannot express, see `ara::mapping::LOST_FIELDS`) and the ARA model (time stretch / content-based fades,
which the ARA region provides). They use the same active-take criterion as
`project_host_take_facts_locked`, otherwise "the inventory says reversed, the render seed says forward"
would diverge again. They are sampled into one (item id -> facts) table and then handed to merge together:
native fields come from the host take, ARA fields from the claimed region, and their key is the same (the
item identity); writing the same table twice separately was the cause of the previous version's two writers
overwriting each other with defaults. Only facts owned by this writer are touched (anything beyond the three
native fields is left alone; the ARA three are written by another path into the same table, and carrying
their defaults here would overwrite true values with defaults, see `RenderFacts::merge_native_fields`). The
ARA-side fields go through another field group of the same table: when the host changes time stretch or
content fades on the ARA side, they also enter `RenderFacts` (same invalidation path as native fields,
without relying on someone remembering to bump manually). The two merge entries each write only their own
fields and never overwrite each other.

The only path for "host changed, re-render immediately": any change in a render fact advances
`render_epoch`, so `PreparedVersion` (the render cache key) is invalidated and `prepare_job` no longer exits
early. Only the fade length had this path before; reverse / channels / loop source did not, which was the
gap behind the report "after reversing, the waveform updated but the sound did not, an edit was needed to fix
it". Only the flag is set here and the notification is left to the document-level entry: the instance that
detects the change is not necessarily the one holding the snapshot (REAPER manages ARA instances per track;
the timer is on the editor instance, the snapshot on the playback instance). `invalidate_render_input()`
advances the epoch and notifies all owners; here it is only recorded inside the transaction and called after
leaving it. The convergence scope is the full key set owned by this writer: the native inventory's key space
is host item identities, plus identities already claimed by ARA regions (a take FX inventory only holds its
own take's items; the other items are enumerated by other instances on the same document). Converging on a
superset never deletes others' keys.

A moved token is a hint, not content: `GetProjectStateChangeCount` advances for item selection, view zoom
and cursor moves, while the enumerated inventory is the truth. The code used to publish + bump the
generation + advance `render_epoch` + rearm rendering whenever the token changed; selecting any item in
REAPER (even one unrelated to this plug-in) lit up "rendering", and an idle project was stirred into rounds
of full mixdowns (field, 2026-11-22: 81 mixdowns in 7 minutes with identical enumerated content each round).
When the content is identical to the published inventory, only the token is recorded and the rendering
pipeline is left untouched; only a real change (geometry, take, name, facts) goes through the publishing and
invalidation path below.

Assembly input B generation: the assembler uses it together with the region table's generation to judge
whether the two inputs read this round moved since the last attempt (see
`DocumentSession::assembly_consumed`): with `unbound` non-empty and inputs moved, publishing is postponed and
retried at the next safe point, which is the only self-healing path for "after paste / drag the clip keeps
having no source".

Why the assembly is only flagged and not re-run in place: assembly writes `clip_ids`, while this function is
reachable from `host_geometries_locked` -> `fade_items_locked` / `clip_for_host_item` (which hold `clip_ids`;
`std::sync::Mutex` is not reentrant) and also from paths holding `transaction`; re-assembling in place
measurably hung two bound test cases forever. Not re-assembling at all is wrong too: the inventory is one of
the two assembly inputs and must re-assemble when it changes. The old reasoning was "an item added or removed
always accompanies a region added or removed, hence a model settle", which does not hold for REAPER
copy/paste: the inventory sees the new item first and the settle round's inventory refresh may be abandoned
because the host project is changing, so the new item never entered the assembly and showed up as a
source-less placeholder (no waveform, no original pitch line, "waiting for host audio assignment" forever)
until the next reload. Now only the flag is set and `flush_pending_assembly` runs at the timer/settle point
holding no related lock.

Log lines: the inventory summary is printed only when its conclusion changes (it used to be one INFO per
enumeration, 111 lines in the field, with the three numbers static in steady state); a real change is the
moment "not claimed after the paste" needs to be seen. The enumeration cost (WP-6) is proportional to how
many per-owner enumerations ran, which in steady state should be 0 (token unchanged) or 1 (only the document
leader enumerates). The claim ratio is a regression reading: a falling ratio is the field shape of
"region-to-item bindings were all lost at settle" (97 clips never get host audio). The number itself raises no
error, so an explicit warning is needed, otherwise the next regression of this kind starts again from
"the UI does not move".

Trigger point 3 (inventory / geometry advance): the merged candidate set is `track_bindings`, written by real
sequence edges, so the first visible sign that "the host graph grew another piece" is this inventory refresh.
An extra attempt here lets the "archive arrives first, graph grows later" window converge in milliseconds
instead of waiting for the host settle. It is rate limited because the inventory refresh runs at the view tick
rate and one failure would repeat with every tick.

Pure geometry changes must invalidate the render too: `facts_changed` only covers the facts ARA cannot express
(direction / loop source / channel mode), while position and length also change what is heard (a clip moved to
another time, a segment trimmed) yet only show in `token_changed`. The old code let only that one advance
`ui_geometry_revision` (the UI) but not `render_epoch` (the audio), so "moving an item: the waveform moved, the
parameter line moved, the sound did not". `project_host_item_geometry_locked` makes the render read the same
position as the GUI, and this gives it a chance to be recomputed.

Why the `token_changed` branch only advances the generation and does not notify owners: `invalidate_render_input`
calls every owner's `prepare()`, and `prepare()` posts to the session actor. This function may be running on that
actor thread (the inventory refresh in `ensure_loaded`), where "post and wait for yourself" is a certain
self-deadlock; the whole test suite hung there. But "wait for the next timer-driven prepare" is empty talk: nothing
in the codebase calls `prepare()` periodically. `refresh_host_transport_tick` (the 20 ms tick) only does clock
sampling / inventory enumeration / assembly flush and never prepare; playback instances have no view timer; the
audio thread only re-queues on `render_wanted` (Capture) and on "window out of range" (window rendering). So after a
pure geometry change advanced the epoch, `PreparedVersion` never matched and a re-queue was never scheduled; the
snapshot stayed on the old version until some other edit happened to trigger a settle. That was the real-machine
symptom: dragging an item with a loop source enabled longer (creating loop cycles) drew the loop in the waveform at
once while the audio only updated at the next edit or reload. The carrier of the notification is the editor session's
automatic render chain (`rearm_render` -> `apply_workspace_edits_with_progress` -> render and publish per playback
owner). It is the same path as "bypass recovery" (`InvalidateAndRearm` of `sample_host_bypass`) and already carries the
in-flight check, ticket re-check and retry budget; here it only sets an atomic and `try_send`s a Wake, with no blocking
wait, so calling it on the actor thread is safe (the bypass recovery path already does). A render already queued
(`render_requested` in flight) means that round's version re-check (the ticket contains the epoch) will recompute with
the new generation; rearming again would be a duplicate schedule and would race ahead with an old-geometry render in
the window where the host geometry has not been read back.

## `refresh_ara_render_facts`

The key is the region key rather than the item GUID, but only when no item identity exists: an ARA-only host has no host
item inventory, so item GUIDs do not exist, and the region key is the only stable region identity in that backend. The
native backend has its own key space by item GUID, and the two never appear together (an instance's backend is fixed over
its lifetime).

Why facts are merged by item identity instead of replacing the whole table: one document may have two instances writing
`render_facts`. REAPER manages ARA instances per track: the editor instance holding the native extension rebuilds the
whole table at each inventory refresh (item GUID keys, native fields are the truth), while a playback instance without a
native adapter goes through this function. This used to replace the whole table with `ara-region-{key}` keys and native
fields hard-coded to false: with two alternating writers the facts flipped each round between `loops=1` (truth) and
`loops=0` (default), `invalidate_render_input` fired each round, the version gate of `prepare_job` never matched, and one
cursor move caused a string of full re-renders (field, 2026-11-22 02:06:22: 4 mixdown rounds in 0.6 s, with "rendering"
flashing in the status bar). The merge semantics: ARA fields are updated as read, unreadable native fields keep the previous
round's value, and the two writers now produce the same table. ARA-only hosts still replace the whole table because with
no native writer there is no "previous value" and a vanished region must be able to delete its row; the region key is the
only usable identity on such a host.

The two key spaces converge separately: with item identities the keys are shared with the native writer (upsert only,
deletion belongs to the native side); with only `ara-region-*` keys the set is exclusive to this writer and converges to
this round's key set as a whole, otherwise old facts would stay after a region disappears and rendering would keep
following the configuration of a region that no longer exists. `merge_ara_fields` is used instead of a whole-entry merge
because this writer only knows the three ARA fields; direction / loop source / channel mode come only from the native
extension and must keep the previous round's true values (see the two-source description in `RenderItemFacts`); whole-entry
replacement would quietly wash them into defaults.

## `note_document_generation`

It must not refresh in place: it is called per instance by the settling party (`end_editing` / archive callbacks, both on
the host thread). Refreshing in place would let one instance's `endEditing` do, for all 105 instances, a full
`resolve_placement` + `geometry_revision` x2 + `geometry`/`geometries` + `ui_scope`; measured 55 ms per round, 52 rounds,
3.2 seconds, all inside the window where the host message pump was stalled. `fetch_max` because the generation is
monotonic: missing one refresh between two settles does not change the conclusion, only makes it one beat late, while `store`
could let an older value overwrite a newer one (the write order of two threads is not guaranteed).

## `refresh_if_generation_changed`

It may only be called on the instance's own worker: it makes real host calls (see `refresh_host_geometry`) and the host
thread budget is fixed (section 3.6). There is a single call site, the first line of `prepare_job` (before taking the
document transaction), which runs on the `hfs-render-prepare` thread. `refreshed_generation` advances before refreshing
because the refresh may fail (authorization lost midway, host project changing); stopping the generation at the old value on
failure would retry the same settle forever, and each retry costs a full geometry solve. One beat late is better than a
failure turning into a spin; the next settle advances the generation.

## `refresh_host_state_for_model`

A settle means "the user just finished editing", so the bypass reading must be up to date at that moment: otherwise `prepare`
queues one entire neural synthesis for an instance that is already bypassed, which is exactly the waste this reading removes.
With the window closed the UI timer does not run, so this path is the only sampling point.

The pending assembly cannot rely on the view timer as its only tick. `flush_pending_assembly` had a single periodic call
site, the 20 ms view timer (the end of `refresh_host_transport_inner`). With the window closed it does not run at all, so the
chain "inventory changed -> dirty -> re-assemble at the next safe point" broke while the window was closed. The UI shows
nothing (the window is closed), but the render side also consumes the assembly result (`workspace_timeline_locked`), appearing as
"pasted clips have no sound". A model settle is the strongest signal of "the host just finished changing" and this path already
does the geometry refresh and bypass sampling; running the pending assembly adds no host call (`flush` returns immediately when
there is no dirty flag). No inventory refresh is added here: `remap_and_log` on the same path already calls `refresh_ui_inventory`
for each owner, and a second one would turn one full enumeration into two, while enumeration has a generation gate and repeated
calls are not cheap.

## `refresh_host_geometry`

Early return without a native extension: this function collects host item geometry, and the only writer of
`document.region_items` is inside it. Without the native extension, the first line of `host_geometry()` /
`host_geometries()` is `Err("host extension unavailable")` and nothing can be written. The code used to rely on
`before.is_some()` (`before` comes from the native host and is `None` when absent) to make the early exit, which could never
hold, so every UI tick walked this doomed path in full.

Re-evaluating placement: the binding candidate set of this round, the write-back target and the chain read by bypass all depend
on "which chain am I on". Recomputing it after every binding is a must (a host reusing the same processor instance may also move
position when a project is reopened) and this is the common entry of all refresh paths.

One region goes through the strong-identity path (the host's direct parent take). Multiple regions (FX on a folder track) cannot
structurally have a direct parent and can only match uniquely by geometry, region by region.

The backoff tier is updated from the solve result before the cache transaction (it only reads the result and generation and does
not touch document locks); `after` is the host geometry generation when the attempt finished and is used to judge that the host
project really changed. Only successful solves are recorded: a failure (authorization lost midway, host project changing) has no
verdict at all, and recording it as "solved, 0" would let normal jitter in the loading window be described as a geometry mismatch.

Document-level versus instance-level change: model/scope changes are document-level facts (53 instances see them at the same
time); the rest (position, fades, take-level facts) is reported only by the instance that actually observed the change. The two
classes use different generation entries, see `note_document_geometry_changed`; the document-level generation is advanced only by
document-level facts, once per model generation, so 53 instances reporting it should not become 53 whole re-assemblies (see
`ui_geometry_model`).

Delegated fades: the whole set of fade inputs is compared. Only the four fade lengths used to be compared, so a changed shape /
curvature / S did not advance `render_epoch`: on the delegating side (the plug-in renders that fade itself) the curve changed while
the sound did not. Shape and the two axes are in the fingerprint as well. `prepare_fades` only records "the render input changed"; the
`render_epoch` advance and the notification of all owners are done by `invalidate_render_input()`.

Gating is per instance: with one region it equals the mute of that item (existing semantics); with several regions the group is only
muted when all bound items are muted, because one muted sub-track should not make the whole group silent. Per-item independent gating
needs support from the render path (a known boundary of plan Task 5.2). The reading is not debounced on purpose: "muted means silent"
is a basic contract, and every hysteresis makes the user hear content that should be muted. A misread at the instant of a take switch is
a host-side anomaly; masking it with state would trade "too loud" for "still sounding when it should be muted", which is harder to
locate. It follows the host reading faithfully.

Reclaiming by the set of live regions and not by this round's `bound`: `bound` is the subset assigned to this instance, and the editor
instance and the playback instance on the same document each have their own assignments, so retaining by one subset would delete the other
instance's edges wholesale. `regions` is the document-level authority (`destroy_playback_region` already deleted by key); reclaiming by it
clears stale edges without hurting sibling instances.

T22, the authorization records have a second writer here: `authorized_takes` / `authorized_sources` had a single writer
(`remap_and_log`), which requires `region_items` and `ui_tracks` to be ready at the same moment. When a project is reopened that is often
false (the geometry cache is invalidated by the revision advance of `clear_renderers`, `assignments` have not been re-sent), so that table
was written empty, the inventory side treated "no record" as "unauthorized", and all clips lost their source at once. `or_insert` and not
overwrite: the table means "the active take at the moment ARA authorized". Overwriting it every inventory round would silently accept a user
switching the active take in REAPER (the GUID would always be equal), and the true cause `take_switched` could never be reported again.
It is only added when absent, which is exactly the semantics "first observed at this moment". Lock order: `region_items` ->
`authorized_takes` -> `authorized_sources`, matching the hierarchy declared in `document.rs`.

## `sample_allowed`

It is extracted into a pure function because the previous round's regression was exactly this sentence written wrong (always refuse once a
document exists), buried inside the `host.sample(|| ...)` closure, which any case that needs a real host can hardly cover. As a pure
function, "with a document it must be allowed" becomes an assertion that can be pinned on the spot.

## `transport_gate_tests::a_document_makes_the_host_sample_authorized`

Invariant: with a document the sample must be allowed. Commit `cafdc1d3` wrote the authorization closure as "allowed only without a
document", so under ARA (which always has a document) no host sample ever happened, the playback cursor froze completely, and the log
did not say a word. This assertion fails on the old implementation.

## `host_identity_tests`

The host self-report is recorded once and an empty name is not a report. CLAP's `clap_host_t.name` is written by the host process: the
wrapper may first give an empty string or `unknown` and the real name arrives later. If the empty string were also recorded as "already
reported", the later call carrying the real name would be dropped and the diagnostics bundle would only ever contain an empty name.

## `host_geometry_cache_tests`

Regression: after writing back to the host the geometry cache must be dropped and the presentation generation advanced. This is one of the
root causes of "the fade did not take effect / automatic crossfade did not run" (see `invalidate_host_geometry_cache`). The case pins two
things: (1) the write-back finalizer really empties the cache; (2) it advances the presentation generation at the same time, so the UI
re-projects instead of waiting for the next occasional geometry change.
