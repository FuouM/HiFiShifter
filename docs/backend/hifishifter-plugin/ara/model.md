# model.rs

Source: `backend/hifishifter-plugin/src/ara/model.rs`

Accumulates the ARA model callbacks pushed by the host into one `AraDocument`.

## Why accumulate instead of mapping per callback

One user operation in ARA is split into several callbacks (for example "copy item" is
`createPlaybackRegion` x N). Mapping on each callback would yield intermediate states, while
`end_editing` is the one edit close point defined by ARA; that is the right moment to map.

## Handle to our id

ARA callbacks hand out handles (`RawHandle`), while the mapping layer needs stable ids such as
`persistentID`. All the correspondences are maintained here, so the mapping layer stays plain data
and can be tested offline sample by sample.

## `MODEL_REMAP_SETTLE`

Consecutive `endEditing` calls inside this window publish once (the first one immediately, the
rest merged).

Why it exists: a REAPER batch paste or delete sends one `beginEditing` ... `endEditing` pair per
item. Every close is a non-preemptible full remap: rebuild the timeline, walk 53 instances,
enumerate the host inventory fully, assemble twice (measured 17 ms per round). A 52-item paste is
52 x 17 ms of host main-thread occupation, during which the host cannot draw its window.

Why the first round must be immediate: merging only applies to rounds that follow closely. After
the first round has published, `ready` is true and the UI does not flash "not ready" at the start
of a batch operation.

## `MODEL_REMAP_DEADLINE`

The latest a merged round must be re-issued. Why 33 ms: `notifyModelUpdates` runs at 5.4 Hz on
REAPER (about 186 ms), too slow as a safety net, while one host main-thread frame is 16 ms. 33 ms
is about two frames, imperceptible to the user, and enough to compress the N closes of a batch
operation into 2.

## `MODEL_REMAP_MAX_DEFER`

The longest a merge may last, so a continuous stream of closes cannot postpone publishing forever.

## `RemapStage`

Per-stage timing of one close (see `remap_and_log`). The only symptom seen in the field was "the
host stalled for 2.2 s" while the log could only state the total, so "is mapping expensive,
assembly, or waiting for a lock" had to be inferred by reading all the code. This type cuts a
close into stages, times each one, and logs a line only when a stage is over budget.

Why `lap` and not `Drop`: stages are explicit, the code between two `lap` calls is the stage. A
scope guard would make "which stage" depend on variable lifetimes, which reads worse than the code.

## `SourceState`

- `sample_access_enabled`: why it is recorded separately: probing showed that after binding the
  host calls `enable=true`, and `enable=false` on deactivation. So `false` means revoked, not
  refused; sampling a `false` does not prove "the host will not give samples".
- `content_version`: the render cache must not reuse old content (design section 4.5). This version
  is folded into `Clip.source_file_fingerprint`, an existing input of the render key.

## `ModelHandle`

One model per document controller. Why it is not process-wide: `document_controller(|| ...)` is
called once per document controller and each model corresponds to one document. A shared
accumulator would let two documents contaminate each other, while the v1 single-instance semantics
is "one instance = one edit track", so one model per document is right.

### `sequence_persistent_ids`

`AraRegionSequence.persistent_id` already carries this value, but a sequence can be destroyed by
the host (`destroyRegionSequence`). After destruction the slot must be marked "gone" without the
identity of later sequences moving up. This parallel table uses an empty string for "the host no
longer acknowledges this slot".

### `pending_sequence_deaths` (G3)

Claimable identities of destroyed sequences: `(order_index, name, persistent key)`.

Why it exists: the track id comes from `context.realtime_key()` (an ARA region sequence has no
persistentID), and when the host rebuilds a sequence the key necessarily changes. A "switch screen
and reload take" would then drop the parameters of the whole track because "the host identity
cannot be found".

Claim rule: if a new sequence matches a pending dead sequence uniquely on `(order_index, name)` it
reuses its key, so the track id stays and the parameters continue automatically. With no match (or
a tie) the new key is used, exactly as before the change.

Why it is not archived: it is the rebuild window of this session and meaningless across sessions
(all keys are reassigned after a process restart).

### `pending_head_tail` (WP-6)

Why head/tail is not installed directly in the region callbacks: `publish_head_tail` walks the
whole region table and allocates a new snapshot; a batch paste of 54 items is 54
`create_playback_region` calls, and rebuilding in each host callback is O(N^2). The flag is only
set here, and the close (`endEditing` / flush of `notifyModelUpdates`) merges them into one install.

### `model_dirty`

The only call site of `remap_and_log()` is `end_editing()`. If the host rebuilds the graph during
project load or background restore without sending `beginEditing/endEditing`, the timeline would
never be published and region-to-item claiming and parameter recovery would stop half-way.
`notifyModelUpdates` is the entry the SDK guarantees the host calls periodically when idle; this
flag makes it recompute only when something really changed.

### `content_versions`

Content generation of each ARA source, indexed by persistentID. Why by id and not by slot index:
the generation is a property of the content, not of "which source number". Storing by slot would
move a generation to someone else when sources are destroyed or reordered, while storing by id
lines up with the `ClipContentIdentity` token: both halves of the key come from the same key.

### `sequence_index_by_model_ref`

Why by pointer: the high-level trait does not hand out the region-to-sequence edge (see the notes of
`create_playback_region`), so it can only be inferred from the fact that ARA gives the same object a
stable pointer within one document. The order is first-seen, equal to the host's creation order.

### `remap_stamp`

Fingerprint of the model consumed by the last successful recompute.

Why it exists: the host's edit transactions are not atomic. One split delivers several
`beginEditing` / `endEditing` pairs within the same millisecond, and each `end_editing` ran a full
recompute. Measured with Cubase 15: one split recomputed the same model 4 times (the mapping
reading of the same `playback_region #0` appeared four times in a row in the log, session of
2026-10-13 at 22:20:54). Each recompute reruns parameter projection, `refresh_ui_inventory` and
GUID claiming and can invalidate render inputs, which was the direct source of the automatic apply
"freeze, then publish" window being interrupted by itself and reporting
`Conflict: host model changed during automatic apply`. An unchanged model is not recomputed.

### `ledger` (T8)

The graph ledger of this model's document controller. Why the model holds it: the bridge's ledger
lives in `ControllerAdapter` while the diagnostics path is on the plugin side. The
`document_controller(|| ...)` closure runs once per model, which is exactly where the handle can be
fetched. When absent it degrades to an empty ledger: the graph ledger is pure observation and the
plugin must keep working without it.

### `last_graph_summary` (T8)

Logged only on change: the host reaches this on every close and the graph reading is identical when
idle; logging every time would drown a real event like "region count went from 3 to 2" in the same
string.

## `PublishBudget`

Duration statistics of one ARA close round ("publish"). `end_editing` is the only stretch on the
host main thread where we occupy it with full work, and its only observability used to be one STALL
line (reported after 2.4 s). With a per-round duration reading, "was this round expensive, how
much, and how many rounds did the merge window eat" becomes a line in the log instead of something
reconstructed in a post-mortem.

## `HOST_CALLBACK_BUDGET_MS`

Why 16 ms: it is one frame; beyond it the user notices stalling before the next repaint. Rounds
below it need no explanation; only the ones above are named in the log.

## `RemapInput`

Why these fields: only the quantities the mapping really consumes: slot and region key (identity),
host item GUID (`ara-item-*` claiming), source and modification identity (ownership), sequence
index (track ownership), the four geometry values, and the source-side PCM grant bit (decides
whether this region can sound). It contains nothing that drifts by itself (timestamps, sample
counters), otherwise deduplication would permanently stop working.

Why the first field is the slot and not the key: the key is assigned by `allocate_region`, but the
fixture/restore paths can construct `playback_regions` directly without touching `region_keys`. If
the row started with the key and was filtered with `?`, those rows would be dropped entirely and
the fingerprint would degrade to "empty == empty", so a real change would be treated as no change
(exactly what `persisted_b_edits_follow_host_identity_...` exposed). Starting with the slot and
allowing key 0 ("identity not yet assigned") makes every row contribute its geometry stably.

Geometry is compared with `to_bits()`: `f64` is not `Ord`, and `-0.0 == 0.0` while their `to_bits`
differ. What is wanted is "the host re-sent the same geometry", and bit equality is stricter than
numeric equality and closer to the intent.

## `RegionFrame`

The ARA geometry of one live region in a frame. It serves one thing only: "after a split the child
segment borrows the parent's media". Curves do not need it: parameter runs live in project time and
a split moves nothing in project time (see `register_split_media`).

### `RegionFrame::geometry`

Why not the region key: `allocate_region` reuses the smallest destroyed slot, and after a split the
left half often gets the parent's key, so the key is not a stable identity. The geometry tuple is.

## `host_color_hex`

Why the conversion: the host gives float components (`ARAColor`) while the kernel timeline uses a
`#rrggbb` string (same format as `ClipLocalState::color`). If any component is non-finite it returns
`None`: better to leave the track at its default color than to write a string downstream cannot
parse.

## `ModelHandle::default` (head/tail adapter)

No `expect`: `Default for ModelHandle` runs on every document creation, inside the host process,
and a panic would take down the whole DAW session. The capacity constant 8192 can only be refused on
resource exhaustion, so it falls back to the minimal legal capacity; when even that cannot be built
it degrades to `None` (the head/tail snapshot is a realtime optimisation, not a correctness
dependency) instead of crashing the whole host with `expect`.

## `ModelHandle::publish_head_tail`

When the adapter creation failed (out of memory), the head/tail snapshot is an optimisation of
realtime reads: its absence only makes the host take the non-snapshot path when reading boundary
envelopes and does not affect correctness. It must not return an error: the caller is on the remap
main path and an error would turn a successful rebuild into a failure.

## `ModelHandle::register_split_media`

After a split, lets the child segment borrow the parent's media identity.

Why this is the only thing left: curves used to be "seeded" here as well: the right half was
explicitly fed a copy of the parent's source-domain curve and cropped by geometry. But parameter
runs live in project time, and a split moves nothing in project time, so curves need no processing
at all. With seeding removed, the only fact left in this layer is "the child shares the parent's
source": at the instant of the split the child has no ARA region of its own and therefore no
granted PCM, and borrowing the parent's media identity gives it a waveform immediately (see
`derive_split_media`). It serves the audio grant, not parameter ownership; the two used to be mixed
together, which was the breeding ground of "curves reset after a split".

Why no cross-frame candidates are needed: the old implementation made every candidate wait a full 8
rounds and gather "at least two segments that touch end to end and cover the parent" before
registering, because curve inheritance needs the parent window to be complete. Media borrowing has
no such requirement: as long as "this new region lies inside the play range of a just-disappeared
region and has the same source", borrowing is safe (same file, same material). The cross-frame
state, the round cap and the candidate table all disappeared, leaving one previous/current frame
comparison.

The criterion is containment and not adjacency: adjacency is not parent and child, since a delete
plus an unrelated create can also be adjacent. Only a child inside the parent's play range can be
its split product.

## `ModelHandle::sync_session_derived_tables`

Syncs the current model graph into the session's derived tables (`regions`, `clip_ids`,
`sequence_*`).

Why it is separate from `remap_and_log`: these tables are for queries: the render path, the
workspace projection and the parameter identity read "which regions exist now and what is each
region's clip id" from them. `remap_and_log` is the heavy work (full-document mapping, parameter
projection, host inventory refresh) and runs only in `end_editing`; the host may read these tables
before the close, and then they must be fresh, or they would show the previous graph (the user sees
"edits do not update ARA"). It is cheap (two table rebuilds and one clone), so every mutation
callback can call it directly, with no dirty flag and no merging.

T13: `clip_ids` must have exactly one writer, and that writer is `remap_and_log`. This function used
to rewrite the whole table as `ara-region-{key}`, and `remap_and_log` then upgraded it to
`ara-item-{guid}`. So any model callback (in particular the `updateMusicalContextContent` REAPER
sends during project load) would reset the ids to the `ara-region-` form. The inventory side's
"re-label" step looks up `clip_ids[key]` in the published timeline for a clip with the same id; with
a mismatching form it never matches, the host track id stays at the previous round's value, and
`present_host_inventory` creates a new track from a stale id and moves all clips to it ("an extra
track appears after a split"). So only absent keys are filled here (a new region needs an identity
before `remap`), never overwriting an existing value.

## `ModelHandle::sync_session_derived_slot`

Syncs one slot only. Why it must work per slot: it is called by the three ARA region callbacks,
which run on the host main thread, and one paste is 52 `create` calls. A full rebuild over 104
regions is "clear the whole table and deep-copy each one": 52 callbacks mean 5,400 region clones
plus 52 table clears, all on the thread that pumps host messages, the direct source of "the host
hangs after pasting a batch of items".

Why it must be item-for-item equivalent to the full version: both paths write the same table. The
full version stays the only authority at close and on structural change; this one only makes the
single-slot case incremental. Equivalence is checked by `a_slot_sync_matches_a_full_rebuild`.

## `ModelHandle::remap_fingerprint`

Why sorted: the order in which the host delivers the same model is not guaranteed; after sorting,
"the same model" has the same fingerprint, otherwise deduplication would be defeated by order
jitter. The remap itself runs at `end_editing` because ARA specifies that all graph changes of an
edit happen between `begin_editing` and `end_editing`, and the model is stable only after the close.

## `ModelHandle::remap_is_redundant`

Factored into its own function so the criterion is testable: the side effects of a remap (version
advance, inventory refresh) are scattered over several places and "did it run" cannot be observed
from outside, while "should it run" is a pure function.

## `ModelHandle::defer_remap_if_recent`

Why "real changes" are not merged: `remap_is_redundant` already skips repeated recomputes by model
fingerprint. What is merged here is the close itself: a batch of item changes delivers N
`endEditing` within 16 ms and each one makes 53 instances re-read the inventory. What is merged is
that read, not the question "whether to read": once the fingerprint changes, the first round has
already been published.

## `ModelHandle::remap_and_log`

Idempotence: the host's edit transactions are not atomic. A split delivers several `beginEditing` /
`endEditing` pairs and each `end_editing` ran a full recompute; measured with Cubase 15 the same
model was computed 4 times in a row (see `remap_stamp`). When a timeline has been published and
this delivery has exactly the same fingerprint as the last one, the recompute would produce
nothing new and would only invalidate the render inputs again and widen the conflict window of
automatic apply.

Why not time-based debouncing: debouncing needs a timer or thread, while "is the model the same" is
a decidable fact: if it is the same, no recompute is needed regardless of how many milliseconds
passed. The fingerprint is both deterministic and testable (see
`end_editing_skips_the_remap_when_the_model_did_not_change`).

Round readings: `DocumentSession::model_rounds` counts how long a close took and how many callbacks
it ate. The reading is taken before every early return, because the "model unchanged" branch is also
a document-level close (it runs the per-instance fan-out of `prepare_renderers`); omitting it would
exclude the most expensive path in the field from the readings. A round that read but changed
nothing must leave a reading: `rounds` growing monotonically with `changed=false` is exactly the
shape of "52 callback pairs ran 52 document-level rounds".

No blocking on the host thread: see `host_query_transaction`. The holder of `document.transaction`
is the editor actor, and while it holds the lock the actor posts to the WebView and may wait for the
host thread. Calling `lock()` on the host thread here would be an ABBA; the field shape is "the
process freezes quietly with not a word in the log" (the slow-lock probe only records after the lock
has been acquired). When the lock cannot be taken the whole round is skipped: `model_dirty` stays
true and the next callback (`flush_pending_model_updates` or the next `endEditing`) reruns the same
model.

WP-9: after skipping, the model must schedule the next attempt itself. Merely leaving `model_dirty`
hands the retry to "the next host callback", which may never come while the project is idle; the
field shape was "after editing the parameter line nothing updates until an item is moved".
`deferred_remap` + `remap_deadline` are the model's own retry gate (see
`flush_pending_model_updates`): a flush 16 ms later takes this path again, by which time the editor
actor has usually released the document transaction. `forced_model_flush` additionally puts "the
model is dirty" into the plugin-side timeout channel, checked by the view beat
(`request_settle_if_overdue`), independent of host callbacks.

Why the project sample rate is injected here: ARA itself has no document sample rate
(`ARADocumentProperties` only has `structSize` and `name`), yet the mapping layer needs it to convert
the host's "project-rate seconds" into the source's own seconds. Otherwise 48 kHz material in a
44.1 kHz project always gets `playback_rate` 1, the material plays out at its own rate and the rest
of the project time stays empty (what the user hears: ARA differs before and after). The only
authority is `ProcessSetup::sampleRate` of VST3 `setupProcessing`; each renderer instance holds it
and the first non-zero value is taken (all renderers of one document share one companion API rate;
a mismatch is itself a host error).

Identity: region key plus sequence persistentID. Position-derived ids move forward as a whole after
the host deletes or reorders, while the parameter table is indexed by id, so edits would attach to
the wrong clip or find no identity. Key and persistentID are tokens the host guarantees stable.
Destroyed sequence slots are not filtered out: filtering would shift later identities one place
forward (a new sequence gets another's id and a really new track falls back to the position
identity, the cause of "an extra track after a split"). Destroyed slots keep an empty string and
`live_sequences` expresses "generate no track".

Whether the round really produced output is set only at the end of `Ok`; a mapping failure is also a
close, but its `changed` must say "nothing new", otherwise the reading would record a failure as a
publish.

Assembly inputs: the content generation is filled in by the model before the assembly inputs are
stored (see `RegionRow::content_generation`): it is the half of the content key that says "did the
material's content change". The mapping layer cannot see `content_versions` (a model-side fact), and
assembly is the common ancestor of the editor view and the render view, so writing it once here
means both paths read the same value. The two input tables each write only their own part: the ARA
side writes the region table and the inventory side writes `ui_tracks`. Clips are not produced here;
they are produced only in `DocumentSession::rebuild_timeline_locked`, which structurally guarantees
that a looped extended item is not drawn as N segments (see the module docs of `editor::assembly`).
There is only one write entry: it advances the generation and registers "assembly inputs changed";
the three things must go in and out together, or the shape "region table changed, inventory
unchanged" would not trigger a re-assembly (see `DocumentSession::replace_region_rows`).

Default compose switch (history): each remap used to set every track to `compose_enabled = true` +
`NsfHifiganOnnx` unconditionally, which overwrote the user's choice with defaults: after switching
synthesis off or changing the algorithm to WORLD, any host edit erased it. It also pushed every clip
into the processor, the amplifier of "most clips are hit" when F0 derivation went wrong (see the F0
source fix of `mixdown::apply_host_pitch_edit`). Now track defaults (`compose_enabled`, analysis
algorithm) are seeded with the assembly, see `DocumentSession::rebuild_timeline_locked`; writing it
in the assembly and not here is because assembly now reruns after every inventory refresh, and
seeding only in the remap would lose it on each rerun. `clip_ids` likewise: it is derived from the
`spans` of the assembly result and is the only writer of "region key to current clip id". Mapping
and inventory layers used to write once each, so in the "identity upgrade" window the two sides
disagreed and `workspace_timeline_locked` filtering by id dropped every clip.

Phase before the inventory: the published graph is the region form, since the inventory has not
arrived and `assemble` takes the fallback path "no item means one clip per region". It lives only
until the re-assembly after `refresh_ui_inventory`, when clips become item-shaped. It is published
because the render and workspace paths read the timeline right after the close, and a brief empty
graph would make them judge the whole input unusable.

Register only, do not enumerate: this section runs on the host main thread (the ARA model thread),
and a full enumeration is `owner x item` host calls: 104 items x 53 owners = 5512 geometry clones.
It used to enumerate synchronously once (after first computing a sort to "pick which owner drives
it"), so every `endEditing` filled the host thread; a batch paste of 52 items meant 52 full-project
scans, and the user saw "the host hangs for a long time". Why registering suffices: the assembly
that follows sees only the region form ("no item means one clip per region"), which lives only until
the inventory lands; the `flush_pending_assembly` at the end of `refresh_ui_inventory_inner`
re-assembles in item form when the enumeration closes. The cost is a UI that is one beat late
(20-120 ms), and that is exactly the trade-off `should_defer_assembly` already made: one frame late
is better than occupying the host. Why register once: `note_structure_change` is one atomic write at
document level, and the real close is done once by the document gate on the next beat
(single-flight). Registering per owner used to be 53 identical atomic writes for 53 instances; it did
not amplify the work but also meant nothing. The executor of the close is the heartbeat's "document
leader", independent of who registered.

Inventory back: assembly input B changed, so assemble again. This is the moment clips become
item-shaped: a looped extended item converges here from "N one-per-cycle region clips" to "one
whole item clip".

Active take GUID at the moment of the grant: why here and not re-recorded on every inventory refresh:
an ARA playback region points at the item's active take (observed on real hardware), so the granted
PCM belongs to the active take of that moment. When `sync_host_takes` rebuilds the take list, only
the take whose GUID matches can carry the granted media; when the user then switches the active take
in REAPER this record keeps the old value, so the new take is not given the old samples until the
ARA model reclaims (the region's source then changes too and this is updated with it). The active
take's source file path is recorded at the same time when readable: GUID is the primary criterion
and the file path is the fallback identity for "switched to another take of the same file" (see
`DocumentSession::authorized_sources`).

Grants follow the item, not only a reverse lookup through `region_items`: `region_items` is written
by binding, and the old binding criterion required "region and item agree on all four geometry
values". A looped extended item yields several regions per loop cycle and is never equal to the
whole item, so none of its regions can bind, so the item has no grant, so `source_path` stays empty
forever, and after reopening the project that clip is silent. The assembler's `spans` say "which
regions this clip consumed" and are decided by containment only, independent of binding; so a looped
item has its grant from the first round.

Why no `clear()`: these two tables are indexed by region key and a key ends in only two ways:
`destroy_playback_region` removes per key, `DocumentSession::close` clears the whole table. One remap
not seeing a key only means "this round's inventory/geometry has not arrived yet" (background
restore, throttling, host adapter temporarily unavailable), which does not mean the grant is
invalid. A wholesale clear would make `sync_host_takes` wipe the `source_path` of every clip at the
next inventory refresh, which the user sees as "waiting for the host to finish audio allocation".
Real take switches are handled by the GUID comparison in `sync_host_takes`, no clearing needed here.

Single geometry-transaction entry: the lock state is read once at the start of the transaction; on
close only the geometry journal updates and the authority hash is unchanged. Split/trim produce no
Move, so no curve is copied or resampled. A geometry-transaction failure only affects this round's
parameter placement: geometry and PCM still publish, and the next round retries with the same delta
(the journal is not committed). A track without active regions may merely be muted; its curves are
kept and not cleared as if deleted.

Media derivation must come before the parameter projection: the consumer of `derive_split_media`
reads this table in the inventory refresh; curves no longer need it (see `register_split_media`).

The clip-starts line is deduplicated by "did the conclusion change": this line is a full reading on
every close, byte-identical in steady state, and a move/split/paste changes it immediately, which is
exactly the line worth keeping (see `clip_starts_line`, which prints only the first 8).

T8: the graph reading on every close: this is the only stable moment after the host delivered the
model; it gives "how many times each of the five creates happened and was rejected", so it can
answer "did the host not send the region, or did we reject it".

`clip_ids` and the published timeline are written once by the assembler: their only writer is
`rebuild_timeline_locked`, so the window "two tables telling different stories" structurally does not
exist; here only the copy this instance saw is recorded, for `remap_is_redundant` to judge "the model
did not change". Only a successful publish records the fingerprint: on failure the old fingerprint
stays and the next attempt retries as usual.

After releasing the lock: the reading is formatting plus one global table operation and must not sit
in the writer critical section (the target of `document.transaction` is P99 <= 5 ms, see section
3.1).

Mapping failure: it must be logged explicitly, being the only clue for "the timeline seen in the DAW
is wrong". Why the instance is no longer unconditionally set to "not ready": only document-level
structural errors reach here (JSON cannot be parsed, region count does not match the declaration).
This path used to `return` directly and skip `prepare_renderers()`, but `ready` can only be set by
it, so if the host did not resend `end_editing` it would never come back. Now: when a usable timeline
was already published it is kept and serving continues (rendering with the previous geometry is much
better than bricking the whole instance); only when nothing was ever mapped (the first attempt
failed) is `ready=false` set. The next `end_editing` retries naturally, and the version comparison
of `refresh_host` triggers again. The first-failure path is the "third writer" of `model_settled`,
through a named entry so the writers stay enumerable (see `DocumentSession::mark_model_unsettled`).
The explicit `drop(transaction)` is needed because `prepare_renderers()` below takes the same
`transaction` and `std::sync::Mutex` is not reentrant, so calling while holding it self-locks on the
spot (a mapping failure on project reopen triggers it); the `Ok` branch already dropped it above.

A real close resets the round counter: the next round starts from `rounds=1` again, so "a transaction
ran 1 round" and "a transaction ran 52 rounds" are distinguishable at a glance in the log.

Import promotion hangs behind "publish done": this round's ARA graph has been written into the
assembly inputs and the inventory has been refreshed, so "which items did the host really claim" is
decidable for the first time. It is placed after `prepare_renderers` so it does not contend for the
same transaction lock. Why take a snapshot first and then reconcile: the input of reconciliation is
data (see `ImportClaims`); it takes no table lock itself, so "calling it inside some lock scope"
cannot become a self-lock. No lock is held here, so a snapshot is asked from the document directly.
When it cannot be had the round is skipped: `ui_tracks` may be held whole by
`present_host_inventory` and this is the host thread, so a blocking take would be an ABBA (see
`import_claims`). Import promotion is a "will come again on the next beat" path anyway.

## `ModelHandle::log_model_round`

One line answers "how many callbacks did this close eat, how long did it run, did it produce
anything". Why the three numbers are on one line: alone each can be misread: a large `callbacks` is
"the host is sending a storm of callbacks" (normal), a large `rounds` is "we are closing furiously"
(a defect), and `changed=false` is "a round ran in vain" (a defect). Together `rounds=52 callbacks=1
changed=false` and `rounds=1 callbacks=52 changed=true` are distinguishable at a glance: the former
is today, the latter the goal. Why edge-triggered: in steady state none of the three numbers
change; the moment they change is the line worth keeping.

## `ModelHandle::note_publish_round`

Records one round's duration and leaves a reading only when over budget. Why deduplicate by budget:
one host edit delivers hundreds or thousands of `end_editing`; one INFO line per round turns the log
into noise (the 8 MB rotated file in the field was once filled by such lines). Normal rounds need no
explanation; only when over budget is it worth knowing how expensive the round was and how many times
cumulatively. Why the tag is `[pub]`: it answers "how long did this publish round take" and uses the
same scale as the readings planned for the publisher thread (rounds / merged / deferred /
budget_hit / elapsed_ms). Until the publisher thread lands it is the budget reading of "publish
rounds"; after it lands the two sets of numbers can be compared side by side.

## `ModelHandle::log_published_revisions`

One line after the close on "which version the readers hold". Why it must come after the close and
before `prepare_renderers`: the symptom the user reported is "I changed it in the host and ARA does
not move / only deleting the plugin helps". The chain has four steps (model callback, `endEditing`
close, editor session reads, render input invalidates) and any broken step looks the same. Only
steps 1 and 2 had logs, so "closed but the readers did not wake" and "the readers woke but the
content is wrong" could not be told apart, and fixing meant guessing. These three numbers are
exactly the same triple (`document.editor_versions()`) that `refresh_host`
(`editor/session.rs::refresh_host`) uses to decide "should it reload", so "model_rev changed in the
log but the UI did not" is a fact visible at a glance, without inferring in the source which path
should advance it. Why a separate method: `remap_and_log` is already long and the values of this log
line are asserted in tests; extracted it reads better and can be reused (the idempotent branch also
wants the reading).

Why it reads the atomics directly instead of `editor_versions()`: the latter takes the document
`transaction` lock itself. The call site of `remap_and_log` held the same lock (it calls this
function after `drop(transaction)`, so it is lock-free here too); reading three counters directly is
equivalent and introduces no risk of a hidden dependency in the lock order. Logged only on change: it
answers "what does the world look like after the close", and the four version numbers and two
booleans do not move in steady state.

## `ModelHandle::log_identity_readings`

T-A0-5: one line on "what does the identity chain look like now". Why it is separate from `[ara]
stuck`: that line answers "where does the render chain break", this one answers "do the parameter
authorities still recognise these clips". When both break they mask each other: `stuck` says
`regions=11/11 sources=1`, which looks perfectly healthy, while `authorities=0` is the direct cause
of the user's "all parameters fell back". Logged only on change: it runs on every close (a drag is
dozens), and the seven numbers do not move in steady state; the moment they change is the event, the
moment "do the parameter authorities recognise these clips" flips.

## `ModelHandle::service_model_thread`

Called from the ARA model thread: drains the host-thread queue on the way.

Why the pump must be here: the pump of `host::marshal` used to be installed only on the host UI
thread (`IPlugView::getSize` / `on_size` / `can_resize`, and REAPER's `plugin_register("timer")`).
But ARA playback requests are pinned to the model thread, so tasks posted for it were never taken;
the field log was `host thread did not pick the request up within 250 ms` with the pending count in
the brackets growing all the time.

Why these four entries: they cover every entry of a host model interaction.
`take_forced_edit_close` is called by the vendored `ControllerAdapter::service_forced_settle` on
every `runtime_mut()` (create/update/delete region, edit session and `notifyModelUpdates` all pass
through), and the other three are the direct entries of the edit session and the model refresh. The
four are mutually redundant: whichever comes first drains the queue.

Why only playback requests may be queued here: we are being called by the host and hold
`&mut ControllerAdapter` on the stack. Putting an arbitrary closure on the queue would allow
re-entering the model at that moment, which is undefined behaviour. The type-level constraint is
`editor::host_threads::PlaybackRequest`.

## `DocumentLifecycle::begin_editing`

Records the host edit session, distinguishing "the host did not notify" from "the delegate callback
was not handled".

Why `clear_renderers()` is no longer called here: `clear_renderers()` sets `ready` back to `false`,
and `ready` takes part in the "does the host conflict" criterion of `ensure_loaded`. During an edit
session the host calls back continuously; invalidating unconditionally at the start of the session
means the whole session sits in a "conflict" reading (user report: every edit flashed "not applied:
Conflict: host changed"). What needs invalidation is content changes: `update_playback_region` (when
the geometry really changed), `destroy/create_playback_region` and `update_audio_source_content` each
take care of it. The session itself only needs to be recorded, so the session side can recognise "the
not-ready window during a session" as deferred.

## `DocumentLifecycle::end_editing`

Why timing this layer matters: ARA callbacks enter our code directly from the host and occupy exactly
the host main thread. Over 1 s makes Windows draw the window as "not responding", while the log used
to say only "what was published" and not "how long it took".

A batch of content changes collapses into one invalidation here: `create/update/destroy_playback_region`
may each be called dozens of times in one edit session (pasting 52 items is 52 creates); they only
`fetch_add`, and the real `clear_renderers` is done once by this statement. It must come before
assembly: `clear_renderers` sets `ready` back to false and advances `revision`; after assembly it
would make the just-published timeline immediately judged "not ready".

The stall-watchdog stage mark: this is the longest stretch of "host main thread occupied by us" in the
whole plugin: full remap, assembly and publish. It must be nameable on its own in a hang scene (see
host::stall_watch).

Why the model remap is not handed to the structure gate: it is a model-level close: the authority of
`region_rows` and `track_bindings` is in the model, and the model can only be rewritten by the ARA
thread (`ModelHandle` is not `Send`/`Sync`, see the notes of `forced_edit_close`). Deferring it to the
gate would mean "wait for the next host callback to publish", and after an isolated edit the host may
not call back for a long time, leaving the timeline at the previous version (a far worse regression
than a stall). What a storm really amplifies is the document-level part (enumerating the whole track
tree, rebinding all regions, rebuilding the whole timeline); that now only registers and the gate
closes it once (see `note_structure_change` at the end of `remap_and_log`). The remap itself is
`O(region)`, the same order as the document size.

## `ModelHandle::allocate_region`

Why destroyed slots are reused instead of always pushing: `region_keys`, `destroyed_regions` and
`document.playback_regions` used to only grow, unbounded in the number of edits in a long session
(every split or move is destroy + create). Reusing the smallest destroyed slot pins all three to the
number of simultaneously live regions. Why reuse is safe: the host uses our `usize` state as an
opaque token, and after destroy the ARA contract says it no longer references it, so handing the slot
to a new region cannot alias a live object. Slots of live regions (and with them the `ara-clip-N`
identity and the renderer assignment) never move, which keeps the invariant "delete does not compact
indices". When identity registration fails, the real cause is fed into the state chain: the host sees
only a null region and then stops delivering regions altogether; the UI would sit at "waiting for
host audio" and the user could only remove and re-add the plugin without knowing why.

## `ModelHandle::refresh_source_pcm`

T7: published PCM disappears only in three cases: the source is destroyed, the content version
changed and the new version is ready, or the document closes. Every other "temporarily unreadable"
case (sample access withdrawn, source in undo history, background, read failure) keeps the previous
copy and only changes state. The old implementation removed `sources` unconditionally at the start,
so one withdrawn access lost the audio for good while recovery depended on the host re-sending enable;
if that callback was lost it never came, and the root cause of "after switching back from the
background the clip waits for host audio forever" was that the only way out was removing the plugin.
Old audio cannot cover new content: `source_content_version` advances on a content change, `SourcePcm`
carries `version` and the render cache key contains it; in the window where the old PCM is kept the
render reads the previous content, the same discipline as Capture's `StaleProcessed`.

T-A1-4: this function runs on every host content/access change and on our own 1 s retry; the old
implementation called `revoke_renderers()` at the top, so a retry hard-cleared every snapshot and
muted once per retry cycle. Only one thing needs revoking: PCM we already hold becoming unreadable.

B5: never granted is not revoked. The old code wrote `Revoked` unconditionally, making "the host has
not yet granted access" and "the host just withdrew access" the same; `decorate_host_media_locked`
reports `Revoked` as the terminal `unavailable:source_revoked`. On project reopen the host usually
creates sources before granting: every clip would briefly read "source revoked" where "no access yet"
is correct. The criterion is whether we hold the PCM.

T7/WP-6: the host repeatedly enables and disables sample access during batch edits and undo; disable
only revokes the render authority and the edit-side copy stays. On re-enable a copy that still matches
the content generation and geometry is put straight back and set `Published`. Before, the state
`Revoked` led to `SourceRead::start`, a full re-read of 14.6 M samples taking 2-3 s that was then
discarded in `publish_source_read_result` as the same generation.

`.max(1)` channels: a host may report 0 channels (malformed or uninitialized); `read_source_pcm`
rejects it with the wording "channel count not in 1..=2", which is a material geometry problem while 0
really means "unknown", so reading as mono is closer to the host's intent (same as in
`create_audio_source`). A read failure records its real cause separately: before, only `log::warn`
was written and "authorized but unreadable" looked on the UI exactly like "not yet claimed"
(`awaiting_region`), an endless placeholder; now `decorate_host_media_locked` reports
`source_read_failed`.

## `ModelHandle::publish_readiness`

T2. Computed on the model side because `audio_sources`, `source_states` and `edit_sources` are only
visible together here. "Regions but zero sources" is its own tier: it is the typical shape of a project
reopen where the host delivered regions but no audio source; separated from "sources exist but not yet
read", the UI can say "the host delivered no audio" instead of an eternal "waiting". Usable PCM is
counted first (see `InputVerdict::decide`): `sample_access_enabled` answers "does the host currently
allow reading ARA samples", not "do we hold audible material". The verdict criterion lives in one place,
`InputVerdict::decide` (pure function with unit tests); `authorized` is still reported but no longer
decides alone, otherwise "the host does not authorize ARA samples" would pin the editor to
`awaiting_samples` forever while the render side is sounding from the PCM in `edit_sources`.

## `ModelHandle::source_content_version_bump` / `note_source_content_changed`

The version lives in its own table, not in `AraAudioSource`: that is the sample shape fixed in the
probe phase with no content version, and `sample_count` / `sample_rate` are used by the mapping layer
for durations and must not be borrowed to hold a version. The version is folded into
`RegionRow::content_generation` by `stamp_region_generations`, the generation half of the content key.

`note_source_content_changed` is the only entry besides the host callback: archive restore (same
persistentID, new content) and the diagnostic/test path that replaces published PCM must also advance
the generation; letting each edit a private vector would produce paths that did and paths that did
not, the kind of divergence this round removes. Generation and invalidation go together (see
`pitch_analysis::cache::content_generation`): generation into the registry changes the key, evicting the old key
releases slot and byte budget; both are facts only the publisher knows. The assembly dirty flag is not
set because identity is a fact of content, not of geometry; triggering a re-assembly would rebuild the
whole timeline for nothing.

## `create_audio_modification` / `clone_audio_modification`

Both leave a trace so the real-machine log shows whether a split used `createAudioModification` or
`cloneAudioModification`, which decides whether the new half has a parent to inherit from; before, both
lacked an entry log and "parameters reset after a split" could not be traced to its first fork.
Notifications go by host handle while plugin-side state is indexed by persistentID; creation is the
only moment both are known (see `DocumentSession::notify_parameters_changed`).

Cloning needs no curve copy: parameter runs live in project time and are independent of which
modification a region belongs to, so a region on the new modification in the same project time sees the
same runs. Curves used to be seeded under a `mod:` key because they lived in the source domain indexed
by item/modification (the former P1 design: `cloneAudioModification` is ARA's dedicated primitive for
"create an independent variant", `ARAInterface.h:2653-2656`).

## `update_audio_modification` / `destroy_audio_modification`

Both used to fall on the default empty trait implementation. A changed persistentID left regions
(which reference by persistentID) judged `UnknownModification` and skipped on the next mapping.
`audio_modifications` is push-only, so destroyed modifications stayed forever and the document grew
unbounded with the edit session while regions referencing them still mapped. Indices are not
compacted (same as `destroyed_regions`), or the reference edges of the others would misalign; the slot
is only marked gone and the mapping layer stops recognising an empty persistentID. Curves need no move
on an id change: the authority key is (root, param, project seconds), not the modification id.

## `log_unknown_transformation_flags`

Why a trace is a must: decoding recognises only the low four bits (1 = Timestretch, 2 =
TimestretchReflectingTempo, 4 = content fade tail, 8 = content fade head). Bit 2 is only a trace and has
no semantics: stretching is expressed by the duration difference, and the mapping layer uses
`durationInModificationTime / durationInPlaybackTime`; for a tempo-reflecting region this ratio is
exactly the host-computed speed relation, so rendering by it is what the bit asks for (see the capability
declaration in `runtime.rs`). The other bits (including bits added by a future SDK) were silently dropped,
against the plugin's "explicit per-region degradation" discipline: what capability negotiation did not
settle may still be sent by the host. At most one line per unknown-bit combination per window. Bits the
factory does not advertise never get here: the library silently drops the whole region to null in
`create_playback_region` by `contains`.

## `create_playback_region`

Why timed: it runs on the host main thread and with a 104-item project one paste is over a hundred calls;
if it is a bit slow the host stalls a bit more and no log line says who was slow.

Why a content change is registered: a split in ARA is `destroy(parent) + create(left) + create(right)`.
`destroy_playback_region` also registers, but at a moment when the two new regions do not exist yet; and
when the five components of the render cache key `PreparedVersion` (model / edit / epoch / scope / keys)
all match, `prepare_job` returns early. Before, `create` invalidated nothing so `revision` stayed at the
value of the destroy, the user report "nothing happens after a split".

Why register only and not invalidate at once: see `DocumentSession::note_content_invalidation`. This runs
on the host main thread and a paste is 52 calls; clearing renderers each time would make every in-flight
host enumeration necessarily abort and back off to 2 s, and that enumeration is the very inventory that
says where the new item should bind, pushing convergence back by over ten seconds. The accumulated count
is `swap(0)`ed once at the `end_editing` close and the view timer covers every beat.

Why the derived tables are synced at once for this slot only: a new region must be visible to the
render/workspace paths immediately (before, it entered `clip_ids` only at `end_editing`, and every read
before then found no identity); see `sync_session_derived_slot`, since a full rebuild per callback would
be 52 times "clear the table and deep-copy each", where each call added just one.

Per-object lifecycle lines are debug level: 52 lines per paste; they answer "what did the host give us",
and the count given and claimed is summarised at `endEditing` (see `log_identity_readings`).

## `update_playback_region`

Why invalidate only when the geometry really changed: within one edit session the host calls back the
same region repeatedly (drag, snap, per-frame alignment) and many callbacks carry geometry identical to the
last. An unconditional `clear_renderers()` would press `ready` back to `false` repeatedly, and `ready`
takes part in the "host conflict" criterion of `ensure_loaded`, so every edit would hit a run of
"Conflict: host changed" (see the same place on the session side).

Why a tolerance comparison and not `!=`: after converting to the project rate the host re-delivers the same
geometry and two values may differ only in the last digits (float/double intermediates, a round trip in the
host). `!=` would judge such "numerically equal, bitwise different" callbacks as changes, with
`revision` / `render_epoch` advancing on every callback and the same conflicts on every drag. The criterion
is `host_value_compatible` (same as split detection, measured sufficient for ARA's double time types); it
blocks only "the host re-delivered the same geometry" and not real edits, whose displacement is far larger
than the 1e-6 relative tolerance.

## `destroy_playback_region`

Why the document-side maps are cleared here: they are all indexed by `region_key`, and region destruction
is the only moment "this key will never be used again" (the slot is reused through `destroyed_regions`, see
`allocate_region_slot`). They used to be cleared only at document destruction; in a long session every
split/move/paste left entries never released, a real unbounded growth.

Why the media lineage edges are cleared too: `split_media_from` is indexed by clip id and was also cleared
only at document destruction, the same kind of growth. Its key is a clip id derived from the region key, and
`allocate_region` reuses the key of a destroyed slot: an edge `ara-region-{key}` never reclaimed would,
once the key is taken by a new region, point to a "parent" of entirely different meaning and borrow the
media identity of other material. Both directions are cleared: this region as the child (key) and as the
parent (value); leaving the latter would let later segments inherit from an edge that no longer exists.
