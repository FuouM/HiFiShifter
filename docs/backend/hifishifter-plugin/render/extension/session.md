# session.rs

Source: `backend/hifishifter-plugin/src/render/extension/session.rs`

Session lifecycle, edit targets, the persisted-state channel and restore merging for
`ExtensionOwner`.

## `ClosingGetState`

RAII timing of one `getState` during a closing undo block. `encode_state` has a dozen early
returns (graph not ready, flush timeout, payload too large...); writing a probe on each
would sooner or later miss one, and the missed one is often the one taken in the incident.

The drop log is Debug and rate limited: while a block closes the host may call once for
**every** component (105 in the reference project), which would be 105 lines per close. How
many calls happened is already answered unconditionally by the `[undo] host entry ...
get_state=N` Info line (see `end_project_undo`); this is the other half, **how expensive
each call is**, a baseline reading to enable when needed.

## `ExtensionOwner::host_backend`

The stored field is written during `initialize`, when the ARA binding window is still open
(see `HostBackend::from_native`), so it is `AraOnly` both when the host will bind ARA and
when it will not; it cannot distinguish the two shapes. The shape comes from `mode()` after
the window closes, and "no native extension and no ARA" is resolved to `Capture` here.

Native extension wins: REAPER has a native extension **and** binds ARA; as soon as the field
holds `Native` the shape question does not exist (it always goes ARA), so return it.

`Undetermined` also checks material: the shape only settles 5 s after `setActive`, and in a
session where the host uses the plugin as a plain insert the user may never open a window,
so the shape stays `Undetermined` forever and preparing as ARA-only would make Capture's
render admission fail. Existing material is itself proof of Capture (see `renders`). A
remaining `Undetermined` means "not decided yet" and preparing as ARA is safe (the richer
shape).

## `ExtensionOwner::native_host`

A separate accessor because it is the only place the generic layer may take the concrete
`NativeHost`: every operation needing the host extension fetches it here and handles `None`
explicitly, so "this step depends on the native extension" is visible at the call site
rather than hidden in a field type. `NativeHost` carries no brand: it is an adapter for a set
of host-extension APIs; the current implementation is REAPER but the generic layer never
names a concrete host.

## `ExtensionOwner::effective_host_capabilities`

Why not `host_backend().capabilities()` directly: that one is computed from `self.host`
(this instance's own native extension), while write capability is actually provided by
**any** instance in the document that holds the project history (the resolution of
`project_history_host`). The frontend used to have a separate `BootstrapFlags` set of
booleans computed with `project_history_host().can_*()`; two criteria inevitably drift and
nobody could say which one counted. This collapses the same rule into one value.

`clip_write` and `undo_stack` are reported separately: `has_project_history()` means
"has an undo stack **and** writable clips", so the frontend's `canEditHostClips()` with
`clipWrite && undoStack` reproduces the existing "no history API means no dragging"
semantics exactly instead of folding it into `clip_write`.

Capture shape must report `capture = true`: the frontend shows the recording guide from it.
The old implementation took the Native capabilities because a native host existed, so
`capture` stayed false and neither the recording entry nor the host MIDI target was visible.

`clip_reverse` and `take_pitch_bridge` also use the same host: they are **structural**
write-backs (item state chunk / take envelope) and the criterion is whether that API set
exists, not whether clips can be dragged.

Placement is a fact of **this instance** and the take-FX override must not erase it: the
block above reads "any instance in the document holding the history API", which under take
FX may be a track-FX instance. The three overridden items do not hold for a take-FX
**target**: an imported item does not belong to this instance's ARA content, a new track
even less, and copying an item carries the whole `<TAKEFX>` block out (the host would create
another instance on the target item). Exposing an entry that is bound to fail is worse than
hiding it.

## `ExtensionOwner::history_authority` / `history_backend`

`history_authority` always returns `Some`-like: turning "no host history" into an
implementation (`LocalHistory`) rather than a skipped branch is what keeps `history_step` /
`history_seek` from silently failing on non-REAPER hosts. Only when neither document nor
session exists does it fall to `NullHistory` (an honest empty stack), still not `None`.

`history_backend` is separate because bootstrap / health probes need only a string, while
`history_authority` creates an editor session when there is no host history (see its
implementation); the probe must be able to answer before the session exists.

## `ExtensionOwner::host_edit_target`

Take FX uses the strong identity first: `parent(2)` is the take bound to this instance and is
more direct than the inventory (the inventory is "the conclusion of the last enumeration",
and the host may just have moved the item). It is accepted only when it resolves to the
**same** item, otherwise fall back to the inventory; never let another item's take pose as
this clip.

## `ExtensionOwner::stop_editor`

Why this is separate from document close: `stop_editor()` used to serve two meanings,
document end (the component is alive and the next document will come) and component end
(the host adapter must really be released). Merged, a document close would permanently drop
the REAPER native extension adapter: when the host reuses the processor instance to reopen a
project, `native_host()` would be `None` after rebind, items are not enumerated,
`region_items` is not filled and the UI stays on "waiting for host audio". Document close
must use `stop_editor_for_document`.

The preparation queue is taken out of the slot rather than left there: `close()` is final,
and leaving a queue with `closed == true` makes the next rebind trip over the same dead
queue; `ensure_preparation()` builds a new one on rebind.

## `ExtensionOwner::prepare_rebind_from_previous_document`

Why not just clear `assignments / sequences / document`: these fields carry "current
document" semantics but their readers are spread over the audio thread, UI timers and the
diagnostics bundle; leaving the old document's restore state, geometry cache, host audio
reading or snapshot makes the new document's first output frame / first UI payload read the
previous project's conclusions. The host adapter (`host`) is **not** cleared: it belongs to
the component, not the document.

`prepared` and "published once" are the two halves of one fact (see `forget_published`).

`pending_restore` is not cleared here: component `setState` may arrive before the ARA bind
(the host restores component state before `setActive`). That payload belongs to the
**upcoming** document, and clearing it would lose the user's parameters. A payload left by
the old document is overwritten by the next successful merge.

## `ExtensionOwner::forget_published`

Must be cleared together with `prepared`: `prepared` answers "which version was computed",
this flag answers "is the product still there". Clearing only one makes the version gate
conclude wrongly either "this version was computed" (the input is never recomputed after it
recovers, so no sound after un-muting) or "it was not" (a wasted computation every round).

## `ExtensionOwner::local_preparation_state`

The in-flight claim also counts as busy: between `wake_prepare` setting the flag and the real
`request` there is a very short window, and with pooling the executor may just have taken the
job; reading only the mailbox would report that stretch as idle. The UI and offline waits use
this to decide "still wait?", so it must be conservative.

## `ExtensionOwner::prepared_snapshot`

Split out because the `Snapshot` diagnostics need the current assignment ranges to compute
per-output readings, while the diagnostics bundle can be exported at any moment and it is
not worth triggering a full snapshot for it. Only "is it prepared, and which version" is
given, which is what matters when investigating "stale render result".

## `ExtensionOwner::host_playback`

The thread is returned together with the lease: callers must post requests to **the thread
that created the lease** (see `render::document::PlaybackEndpoint`). If only the handle were
returned callers would have to guess the thread, and a wrong guess leaves the request in a
queue nobody drains.

## `ExtensionOwner::refresh_document`

Why two methods: this method is called outside `transaction` (`restore_state`) and also
where `transaction` is **already held** (the archive merge path of
`DocumentSession::prepare_renderers`). `std::sync::Mutex` is not reentrant; sharing one
"takes the lock itself" implementation would self-deadlock, which was exactly the reported
"host not responding when reopening an ARA project".

Contract now: this method is the **lock-free entry** and takes `transaction` itself;
`refresh_document_locked` requires the caller to hold it. Any future call site must choose
explicitly; there is no "implicit locking" variant.

`refresh_document_locked` takes `&DocumentSession` instead of upgrading itself: a locked
caller already has that reference (`prepare_renderers` is `self`), which saves a Weak upgrade
and makes "which document's lock is held" unique in the signature.

The per-owner loop must be rate limited and shares one bucket with the same reading in
`document.rs` / `ara.rs`: three call sites of one thing; counting separately would distort
"how many times was it reported".

Notify only, as in `DocumentSession::notify_render_input_changed`: the host handed back a
state to merge; it is not "recompute all 53 instances now".

## `ExtensionOwner::restore_state`

- Container decoding is transparent to the **legacy format** (bare `EditState`): without the
  magic the whole block is read as legacy. Failing to read means losing the user's existing
  edits, so this compatibility is not optional.
- A manifest failure is only logged: losing PCM must not make the parameter curves unreadable;
  they are two independent user assets and the parameters are the more expensive one.
- Component state is a "confirmed" fact: it may override a tentative origin (copy/paste of an
  Event FX must be able to correct the old value). Whether it belongs to the current host
  reading is validated by HostClock every block.
- Capture user curves go to the session, not to `pending_restore`: its reader is
  `merge_pending_restore`, which only serves ARA documents (a no-op without a document, see
  `refresh_document`). Handing the curves to the session makes it overlay them on the next
  timeline load. The session may not exist yet (the user never opened a window); then they are
  stashed on the owner and redelivered when `capture_session()` creates the session.
- G5: whether the payload arrived inside an edit session (see
  `EditState::arrived_in_edit_session`). `document` is hoisted out because the next question
  "is the host replaying" needs the same document, and taking locks consecutively in one
  statement would stack the owner lock and the document lock.
- The component channel is also an "external payload": only a cold start or an edit session
  (undo/redo) may overwrite. Repeated focus switches / component re-deliveries must not
  overwrite the live authority with old arrays.
- G5-2: is the host replaying its undo stack. Parameter-edit undo points travel through the
  **component state** channel: on Ctrl+Z the host calls `setState`, which neither enters the
  ARA edit session nor goes through the plugin's own undo button. The old implementation only
  knew those two conditions, so a replayed payload was downgraded to "gap-filling only" and
  the root track the user drew stayed as is; undo appeared to do nothing. Criteria sorted by
  provability (see `DocumentSession::authoritative_restore`): (1) the host undo cursor moved
  **back** (readable in REAPER, the hardest evidence); (2) otherwise fall back to "this payload
  differs from the live state", meaning the host returned content we do not currently have,
  so it is not "the same one again". If neither is available keep the old behavior (gap
  filling only); do not guess.
- Host replay (Ctrl+Z etc.) is authoritative: the host's auto fade is the truth, so this
  session's `auto_fade_intent` cache must be invalidated; otherwise `model_auto_fades` keeps
  using the last written value (often 0) and undo falls back to step 1's fade-in length.
- T-D5: a payload already merged is not requeued. When the host re-delivers the same save
  (reopening the editor, redo after undo, document rebuild), replay is duplicate work and on
  failure re-ignites "not read back". The boundaries of the two criteria are in
  `restore_is_redundant`.
- The duplicate log is Debug and rate limited, not Info: one undo hits **every** instance (51
  times in the field). Info is session narrative (countable by hand); this frequency is
  high-frequency tracing. Raise the log level to High to reproduce it when needed.

## `ExtensionOwner::reset_restore_budget`

A new payload restarts the wait bookkeeping; otherwise the 10 s spent by the previous payload
would immediately apply to this one.

## `ExtensionOwner::restore_digest`

A digest of a payload (T-D5): the same save re-delivered is not replayed.

Why a "user data" digest and not a byte digest of `encode()`: see
`EditState::user_data_digest`. The encoded bytes contain `revision`, which we increment on
every merge. With a byte digest "does this payload differ from the live state" is **always
true**, so every `setState` is treated as an authoritative replay: one host Ctrl+Z makes 52
instances each run a full merge.

Why field-level comparison does not work: the digest has to cover both "the user really
changed parameters" and "the host just gave the same thing again", and listing fields one by
one would miss cases as the schema evolves.

## `ExtensionOwner::restore_is_redundant`

Whether the payload is "already in place, merging again only yields the same result"
(T-D5).

Two criteria with different scope:

- **Document level**: this payload is the one **another instance** just merged, and the live
  authority has not changed by a single byte since (see
  `DocumentSession::payload_already_merged`).
- **This instance**: this payload is the one I merged last time, and since then **I** have no
  new payload pending and nobody has changed the live authority.

Why the document-level criterion is the direct fix of field issue E3: one host Ctrl+Z hands
the same component state to **every** instance (52 in the field). The old implementation had
no criterion here: the digest contained `revision`, incremented on every merge, so "same as
the last merge" was always false. The result was 52 full merges plus 146 render-invalidation
requests, and the user saw "host stuck for a long time".

Why the live state must be asked again: "same as the last merge" is not "same as now". The
user may have drawn between two `setState` calls, and then the same payload **must** be
replayed: undoing back to that state is a genuine rollback. Comparing only with "the digest
of the last merge" would swallow that rollback entirely.

Why `changes_authority` is a closure: it computes the full digest of the live authority
(clone plus serialization of the whole `EditState`). That cost should only be paid when this
instance's criterion really needs it; once the document-level one holds, the conclusion is
already known.

If no digest can be built, the live state itself is broken (half-written, over budget).
Merging once more cannot make it worse, so leave it to the existing gap-filling path.

## `ExtensionOwner::host_replayed_its_undo_stack`

Why ask the host instead of guessing: see `NativeHost::undo_cursor_moved_back`. The cursor
direction is the only provable evidence in `setState` that "this is a replay". When it cannot
be read (non-REAPER host, not on the host thread, no undo API) it returns false and the
digest criterion takes over: each criterion covers half and neither pretends to answer the
other's question.

## `ExtensionOwner::payload_changes_the_authority`

The criterion is the "encoded user data": `restore_digest` already defines what "the same
user data" means. It encodes the **persisted form** (display arrays stripped), so a pure
geometry change or pure display refresh is never misjudged as "content changed". Comparing
the two states directly is less likely to miss something than listing fields.

When no digest can be built it returns false: the live state itself is broken (half-written,
over budget), and "overwriting once more" would not improve things; leave it to the existing
gap-filling path.

## `ExtensionOwner::restore_signature`

The host graph's shape digest: **the only clock of the wait** (T-D3). "Has the host moved"
must be answered by one comparison. Hashing `track_bindings` / `regions` / `region_items`
together means any real delivery changes it while our polling does not; so "ten seconds" is,
for the first time, really "ten seconds of host inactivity".

## `ExtensionOwner::has_pending_restore`

Needed as a read-only question because the save path must decide whether the in-memory edits
are the user's data. A payload still pending means they are not. See
`DocumentSession::has_unmerged_restore`.

## `ExtensionOwner::merge_pending_restore`

Why wrapped one more level: a restore failure used to leave only the `log::warn!` at the call
site, so neither the user nor the diagnostics bundle could see "were the parameters read back
or not". The wrapper writes the result into `restore_status` so the four call sites need not
each repeat it.

T-D3, waiting advances only on host-graph changes: the old implementation used "how many
times we polled" as the budget, so the faster the UI refreshed the faster the budget burned,
and a 10 s window could print 38.2 s. There is now a single origin, the moment the graph
signature last changed. Only when the signature is unchanged and `RESTORE_WAIT_WINDOW` is
exceeded is "not received" reported once, and it is **not reported again** until the host
graph changes again.

Check whether a payload exists first: the success path `take()`s pending; only "present on
entry, absent on exit" proves this call really merged the state. Without that premise an
instance that never received a payload would also be recorded as "restore succeeded".

Same user data already in place means consume it and do nothing (see
`DocumentSession::last_merged`): one host Ctrl+Z hands the same component state to every
instance and **only one** needs to merge it for real. The old implementation had no
criterion here (the digest contained `revision` and never matched), so 52 instances each ran
a full merge and each advanced `render_epoch`, followed by 146 render-invalidation requests.

It must be **consumed**, not kept: keeping it makes the next `refresh_document` try again and
it never succeeds (the user data is already in place), so "unmerged payload remains" would
be permanently true and the save-path guard would stop persisting every later edit.

## `ExtensionOwner::classify_restore_identity_error`

T18: whether an identity failure of `reconcile` means "waiting for the host graph to rebuild"
or a real failure.

Why a pure function: it is the **only criterion** of that round, and it decides whether the
user sees "still waiting" or "not read back", two statements whose actionable meaning is
opposite. A pure function makes six boundaries unit-testable without building a whole ARA
document.

Why wording and not an error type: `reconcile` returns `Result<(), String>` (`state_channel`
does not depend on this module's error type) and the three identity errors all contain
`identity`: "ARA edit identity missing...", "...missing or ambiguous in rebuilt host graph"
and "ARA saved edit identities are ambiguous...". Other errors (revision exhausted) are real
failures.

Why `identit` and not `identity`: the third wording is the plural "identities are
ambiguous"; matching the whole word would miss it, and that is exactly the shape "two archive
records point at the same host track" that most needs continued waiting.

## `ExtensionOwner::merge_pending_restore_inner`

The timeline is checked first: `assigned_timeline` returns "host timeline unavailable" while
the timeline is not yet published; treating that as a failure would make a normal reopen show
`RestoreUnresolved`. It is classified as "still waiting for the host to settle", leaving a
readable reason.

The candidate set only takes the tracks assigned to this instance: component state is a
**per-instance** archive and carries only the tracks this instance serves. The document-level
archive goes through `DocumentSession::merge_archive_restore` whose candidate set is the
whole `track_bindings`; the two channels have different views by nature.

The merge core already lives on the document: `DocumentSession::merge_restore_locked` is the
single implementation shared by the **document-level** archive and the **per-instance**
component state. Two implementations would drift, and drift here costs exactly "parameters
not read back after reopening the project".

## `ExtensionOwner::encode_state`

Contract: only "the caller-supplied state stream is invalid" may fail; **any** of graph not
ready, flush timeout, reconcile failure, fade metadata in flight or payload too large
degrades to "return the best currently available payload". The host treats a `getState`
failure as "plugin save failed", which is much worse than saving a slightly older snapshot.

WP-1 reading, "did the host ever fetch": whether the host writes our curves into undo points
only had indirect evidence (0 lines of `[undo] snapshot scope=document`). That line can only
prove that **our branch** did not run, and not running can mean either a wrong criterion or
that the host never came. This counts the latter: how often `getState` was called inside the
closing-block window. It is at the very start of the function because every
`Undo_EndBlock2` callback must be counted, including the early return for "graph not ready",
the most common one in the load window.

Why time it as well: "the host came, but how expensive was the fetch" is the other half of
the same question. Closing a block is synchronous on the host main thread, and one more
millisecond in `getState` is one more millisecond of project freeze. The counter answers
"did it come", `ClosingGetState` answers "how long did it take".

Flush failures are not propagated any more: the actor may be running a long synthesis;
waiting 10 s and then failing freezes the host save thread and still cannot save. Use a short
budget and keep encoding the current authority.

No actor flush while closing an undo block: `Undo_EndBlock2` synchronously calls back into
this function to produce the undo snapshot. The block can only close because **all in-flight
parameter writes were acknowledged** (the `requests.is_empty()` criterion of
`finish_if_idle`), so `edits` is already current. Another 200 ms actor flush would just wait
on the host main thread; the field line `flush before save failed ... saving the committed
state` was left by exactly such a timeout, and a timeout means the host receives a snapshot
that "may lack the last stroke". Normal saves (Ctrl+S, host autosave) still flush, because
there is no "all requests acknowledged" guarantee then.

"Graph not ready" is a normal path, not an alarm: at FX creation the host calls `getState`
before `setActive`, so **every normal load** hits it once. Logging it as WARN would let 81
lines of normal-path noise in the field drown the real WARNs. An escalation is still kept:
consecutive hits mean the host never gave us the graph (or we never converged), and then every
user save returns the previous snapshot, a conclusion someone should look at. The first hits
only log Debug; crossing the threshold (`ESCALATE_AFTER`) raises it to Warn. When the graph
is ready the consecutive counter resets, so a normal load leaves no permanent noise.

While closing an undo block the payload must be a **document-level** full snapshot (see the
caller of `encode_state`): `Undo_EndBlock2` calls back synchronously to produce the undo
snapshot. The authority is **document-level** (`DocumentSession.edits` is shared by 53
instances) while the payload is **instance-level**; a view/editor-shaped instance does not
even have a renderer assignment, so `tracks` of `assigned_timeline` is empty, `allowed` is
empty and the payload has no curve at all. The host then stores an empty undo point, and
after Ctrl+Z the parameter lines do not move (16 occurrences of `block closed: nothing to
flush` in the field). Normal saves still prune per instance: that is the ARA save contract
(a component owns only the tracks assigned to it).

Curves are pruned by **root track**: the authority is root-scoped, a component serves only
its assigned tracks and so keeps only runs on those roots. Without pruning a component would
write another component's parameters into its own archive (especially visible when two
components share the same source/modification identity). The syllable cache is pruned by clip
identity: the clips it really holds are the clip set visible at this component's save time,
independent of the authority's root scope.

Fade metadata in flight does not fail: keep the whole fade table; restore reconciles per clip
identity, and losing a few entries beats being unable to save at all.

The save carries the analysis baseline cache: it is not edit truth, but cold-restore
rendering needs the "original values" to compute the offset of user curves relative to the
source pitch. The authority still stores explicit edits only.

An instance that was bound to ARA but whose document closed must not fall through to the
Capture branch: Capture's `self.edits` was never written by ARA, and serializing it would
overwrite all user edits with an empty state. Keep the last good payload (or the restore
payload not yet merged).

Capture shape: user curves live on the session, not here. `self.edits` was never written by
any Capture production path; serializing it yields a syntactically valid but semantically
empty `EditState` (the direct cause of "all parameters lost when reopening the project"). The
real authority is `EditorSession::timeline`, see `editor::capture_edits`. `edits` still
writes a default `EditState`: `restore_state` must be able to read it back, and ARA fields
should be empty in Capture anyway.

## `ExtensionOwner::capture_edits_for_save`

Order: the live session first, then the restore payload, then the owner's stash. The order
cannot be reversed: live edits are what the user just did and are the most authoritative; the
restore payload is an archive "not yet merged into the timeline"; the owner's stash is "the
session does not even exist yet". Reversed, one save would overwrite the curves the user just
drew with an old archive.

Not just `is_loaded`: after restore and before the actor's first load the timeline may
already have been written (restore path / tests); that is still the live authority and must
not fall back to an empty payload.

## `ExtensionOwner::wrap_component_state`

The manifest only carries paths because PCM lives in sidecar files (see `capture::sidecar`).
The component-state budget is `MAX_COMPONENT_STATE` (64 MiB), while 4 minutes of stereo at
96 kHz is already 184 MB, and component state also goes into every host save and undo
snapshot. The manifest is a few KB.

The event origin is an instance-level fact and must persist with component state: when the
host next reports only the absolute domain, the plugin can still map it back to the event's
local timeline. It is persisted even when there is no take yet.

Why return the **bare** `EditState` bytes when there is no Capture data, for two reasons:

1. those instances have nothing extra to store, and a container would be pure overhead;
2. more importantly **compatibility**: the output of `encode_state` used to be the encoding
   of `EditState` (a piece of JSON on the ARA path). Adding a container would make every
   existing consumer and existing project read something it cannot understand, although they
   were perfectly fine.

So the format becomes "a container only when there is Capture data, otherwise the legacy
format", and `decode` accepts both. The asymmetry is intended: new information needs a new
format, old information does not.
