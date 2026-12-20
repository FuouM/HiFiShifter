# document.rs

Source: `backend/hifishifter-plugin/src/render/document.rs`

Per-document state of the ARA plugin: the document registry keyed by the real controller
identity, the editor-facing workspace views, edit and restore bookkeeping, the readings that
feed the status snapshot and diagnostics bundle, and the publish/assemble pipeline. The pages
below record the reasoning behind the items whose source comments were shortened.

## `WorkspaceView`

The one statement of "what the editor saw". The old implementation kept a table indexed by
fingerprint (`last_workspace_views`), which turned "which view is this edit based on" into a
lookup that could miss, and a miss threw away the user's whole edit. A value cannot miss.

`params` is an `Arc` because one root-track array can hold hundreds of thousands of frames;
the editor clones a view on every read, while the commit gate only reads. The `Arc` lets
"record the view" and "read the baseline at commit time" share one allocation.

## `ArchiveReading`

A reading of the ARA document archive channel. Its four callbacks used to log only with
`log::info!`, so nothing reached disk on user machines. The question "did the host use the
archive channel at all?" could not be answered on real hardware, yet the fix depends on it
(the archive channel is not the VST3 component-state channel). The same facts are now kept as
a reading that appears in the log (rate-limited) and in the diagnostics bundle.

It lives on the document because `storeDocumentToArchive` and
`beginRestoringDocumentFromArchive` are document-controller callbacks, so their readings are
document-level.

## `EditHealth`

A reading of "was your edit adopted". Of the 11 fallback paths listed in section 1.3 of the
design review, 9 had no string at all: a rejected write-back left one rate-limited log line,
and a silently dropped track left not even that. The only thing the user could do was "draw it
again", which is hard to tell from "the data was flattened". The same facts now go into the
status snapshot and the diagnostics bundle.

There is no "capture reading" any more. That column counted curves the atlas `capture()`
refused to write back. Curves are now produced only by explicit writes (`set_param_frames`),
and a failed write becomes a command error directly, so there is no "silently not written"
intermediate state left to count.

## `RestoreMerge`

Why "still waiting" and "failed" are separate outcomes: the host graph grows block by block
when a project is reopened, so when the archive arrives the regions are often not delivered
yet. Identity mismatch at that moment is not a failure, only "not grown yet". The two outcomes
need opposite handling: one must keep the payload and retry, the other must be reported.

## `FORCED_EDIT_CLOSE_GRACE`

Grace period before the plugin force-closes an editing session that was never closed.

Why it is much longer than `EDIT_SETTLE_GRACE`: that one judges "the host already sent
`endEditing`, the reader merely blocked it", so convergence is certain and a short wait is
risk free. This one judges "the host never intended to close", and a legitimate editing
session can last long: hosts usually `beginEditing` on mouse down and `endEditing` on mouse
up, so one slow drag can exceed 2 seconds. Force-closing after 2 seconds would commit the model
in the middle of the user's drag, making the curve jump and fragmenting the undo stack.

8 seconds covers any normal interaction and is short enough that the user does not wait long
when the host really hung.

## `SourceState`

Why three states instead of a boolean: the three "no PCM" situations are handled completely
differently.

- `Published`: PCM present, normal.
- `Revoked`: the host temporarily took back sample access (or moved the source into undo
  history). It heals itself: the next grant or a plugin-side retry restores it, and the UI must
  not call it "waiting for allocation".
- `Failed`: access is granted but reading failed (a real fault whose cause must be kept).

Collapsing them into one boolean is exactly why "after switching back from background the clip
keeps waiting for host audio" looked like "the host is still allocating the region".

## `InputVerdict`

Why not a boolean: `ready` only answers "was the render permission restored", not "is the PCM
actually there". So "the host authorized 0 sources" and "all fine" looked identical to the
plugin and the UI could only say a vague "waiting for host audio". The verdict separates four
situations, each with a different next step.

### `InputVerdict::decide`

Why a pure function: this verdict is the master switch behind "parameter line springs back
after drawing / the operation seems to have no effect". The editor treats `verdict != Ready`
as "material has not arrived yet" and handles every material-dependent action as "wait one
tick and it will work". Unit tests must be able to pin it directly instead of starting a host.

Why `usable` is checked before `authorized`: they answer different questions.

- `authorized`: does the host allow reading ARA samples right now;
- `usable`: do we hold PCM that can sound (`edit_sources`).

In the REAPER-Linux `[editor, view]` shape the former can be constantly false while the render
side still sounds from `edit_sources`. Judging by the former would pin the editor on
`awaiting_samples` forever while the render side sees `pcm=1` for the same document: two
truths. So the order is: first ask "can it sound", then ask "which step is stuck".

## `InputReadiness`

Why so many counters: when a user reports a fault, the question is "which step is stuck". A
verdict alone forces guessing again; giving regions, sources, grants, published and failed
counts together identifies it from a single log line.

## `PlaybackEndpoint`

Why the thread is stored with the lease rather than once per process: the
`PlaybackRequestHandle` guard compares the thread that created the handle:

```text
if endpoint.thread != current().id() { return Err(InvalidState(...)) }
```

A process can hold several ARA documents (multiple projects or instances) and each document
controller can be created on a different thread. A process-wide `OnceLock<ThreadId>` remembered
only the first thread, so the second document's playback requests were posted to an unrelated
thread and never executed. With the thread travelling with the lease the two facts cannot
diverge.

### `PlaybackEndpoint::supersession`

The transport-request ticket domain of this endpoint. The supersession rule of
`editor::host_threads` only applies inside one domain, and transport and positioning use
separate tickets: SetPosition must not void a queued Start/StopAtPosition.

Why per endpoint, not per process: with process-wide ticket numbers, any delivery for any
document would judge another document's queued request as "superseded" and drop it silently
(multi-project tabs or two instances: "pressed play, nothing happened"). With the domain on the
endpoint, supersession matches user intent. The full rule is documented on
`editor::host_threads::SupersessionDomain`.

## `ASSEMBLY_RETRY_BUDGET`

Upper bound for deferring a publish because "the two inputs are from different generations".

Why 2 s: while an item is dragged the manifest can publish a new generation every 100 ms, so
"inputs moved, wait a bit" would hold forever. 2 s covers any real mismatch of the two inputs
(40 to 120 ms in field logs) and is far shorter than the time a user accepts for "I finished
dragging and it has not updated". After the budget is spent the publish proceeds as usual (the
UI must not starve) and both generations are written to the WARN line.

## `should_defer_assembly`

A pure predicate (unit-testable). Its arguments are four facts already read, so it touches no
lock, no host and no state other than time:

- `unbound`: number of regions that did not attach to any item this round;
- `consumed`: the pair of input generations consumed by the last assembly attempt (`None` =
  no previous attempt);
- `inputs`: the generations read this round;
- `deferred_since`: start of the current deferral run (`None` = not deferring);
- `now`: supplied by the caller so tests need not sleep.

Three criteria, each tied to a real misjudgement:

1. `unbound == 0` means do not defer. This round is the answer; deferring only delays a frame.
2. `consumed == Some(inputs)` means do not defer. Both inputs are bit-identical to the last
   attempt, so trying again yields the same conclusion; deferring is a pure loss (the UI stays
   on the old timeline).
3. `consumed == None` means do not defer. There is nothing to compare with, so "inputs moved"
   is meaningless, and the first assembly must produce something (otherwise cold start stays
   blank forever).

The only remaining case, `unbound > 0` with moved inputs, is "the two inputs may not be aligned
yet". The budget ([`ASSEMBLY_RETRY_BUDGET`]) caps it: while an item is dragged the manifest
changes every generation, and without a budget the deferral would last until the user lets go.

## `AssemblyOutcome`

Why not a `bool`: "deferred" and "published" must be treated differently. When deferred,
`assembly_dirty` stays set (try again at the next safe point); when published it is cleared.
With a boolean the only possible shape is "the caller reads the flag once more", and the gap
between the two reads is exactly where a new race appears.

## `PendingImport`

Why a separate ledger: the only fact an import command can observe is the item GUID the host
gave back. When that item is claimed by the ARA graph is decided by the host's editing session
(125 to 299 ms measured on site), while the command receipt lives for only tens of milliseconds.
Tying the two to one timeout can only translate the host's scheduling delay into our failure
rate (the user sees "import half succeeded").

This table is the single ledger of "who has not arrived yet": register at import, reconcile on
every ARA-graph publish round, and once matched promote and strike it out.

## `same_source_path`

Why a comparison function: the paths come from two channels, the path the user picked (import
command) and the persistentID reported by the host (ARA / manifest). On Windows their case and
separators can differ. This predicate only decides "should this waveform request wait", so
loosening is safe, and it can only loosen to the files we registered ourselves.

## `UNBOUND_WARN_STREAK`

How many consecutive rounds a region may stay unclaimed before a WARN is worth it. ARA claiming
happens in rounds; on site one round is tens of milliseconds and the normal intermediate state
healed within 213 ms. Three rounds cover "the host is one beat slow" without hiding a region
that really cannot attach. Anything below it is logged at DEBUG.

## `ImportClaims`

The snapshot of facts needed to reconcile pending imports. The caller computes it before or
after taking its own locks and passes it in as arguments.

Why data and not a method: the previous reconciler took the `region_items`, `clip_ids` and
`ui_tracks` locks, while its caller `present_host_inventory` held `ui_tracks` throughout.
`std::sync::Mutex` is not reentrant, so this small reconciliation hung the whole host: REAPER
became unresponsive after a successful import (`AppHangB1`), and the status-bar reading
`plugin_get_apply_state` only surfaced 30 s after the host thread stopped pumping messages.

With the inputs turned into data, the reconciler **structurally cannot** take a lock any more:
it holds no tables, only a snapshot. This class of defect should not be prevented by "remember
not to write it".

### `ImportClaims::clip_for_item`

Two criteria in one order: a live region that claims the item means there is a source;
otherwise fall back to the host inventory, where a placeholder can at least be drawn. It is the
same edge as `clip_for_host_item` / `gui_clip_for_host_item`.

## `ApplyOutcome`

Why one more value: "published" and "this round had nothing renderable" must be separate. The
latter must not write `applied` (the next round would not retry and nobody would pick it up when
the host next publishes the real model), and it is not an error either (that is what made the
status bar flash red). See `crate::render::input::RenderOutcome`.

## `archive_merge_due`

Two rules: when not inside the backoff window, try (first time, or the window has passed); when
inside the window but the decision inputs changed, also try. The backoff exists to stop an
O(curves) rebind on every frame; once the input changes, the reason for the previous failure no
longer exists, and waiting out the window only keeps the user's edit absent for longer.

## `StructureChange`

Why registering and settling are separate: for every structural host change (delete, paste,
undo, add plugin) REAPER destroys and recreates **every** ARA instance, so the same document
receives over a hundred `endEditing` / `bindDocumentToExtension` / allocation callbacks within
seconds. Doing document-level full work (enumerate the project, rebind all regions, rebuild the
whole timeline) in each callback is `O(instances x document size)`: on site one delete of about
124 items produced 105 instance callback groups and kept the host programming thread busy for
3 to 6 seconds. The callbacks only register (two atomic adds); [`StructureGate`] settles
**once** after the host goes quiet.

## `StructureGate`

### The problem it solves

The structural-change callbacks are per-item / per-instance, but the settle they need is
document-level (enumerate the whole track tree, rebind all regions, rebuild the whole
timeline). Running the document-level work in every callback is `O(N^2)`: on site, 105
`begin_editing` calls in 5 seconds, each followed by a whole-project enumeration.

The gate separates the two: callbacks only call `note` (O(1)); one tick point settles by the
rule below, so one batch of changes causes 1 to 2 rounds of full work.

### The rule (when the gate opens)

```text
may settle  <=>  coalescing window passed (SETTLE_MS since the LAST registration)
             or  MAX_DEFER_MS since the FIRST registration
```

The second condition is starvation protection: while the host keeps editing, every
registration pushes the coalescing window back, so with only the first condition settling would
be deferred indefinitely (a 5-second delete storm would never settle even once). It is the same
technique as `MODEL_REMAP_MAX_DEFER` of `ModelHandle`, with the scope widened from "model" to
"structure".

### Why single-flight and backoff

Single-flight: one enumeration walks all owners x all items. Two owners enumerating at once is
not only wasteful: they trample each other's grant criteria (the `checked` post-check fails), so
both judge "this round is incomplete" and neither publishes. After serialising, the latecomer
reuses the earlier result.

Backoff: a grant being revoked in the middle of an enumeration is the **normal** case
(`UpdateItem` / `UpdateArrange` call back into ARA synchronously). Retrying immediately after a
failure amplifies one jitter into a storm. Backoff stretches the retry interval from 250 ms up
to 2 s, and consecutive failures record only one reading.

### Why timestamps are milliseconds, not `Instant`

They must start from zero in `Default`, and `Instant` has no "never" value. Milliseconds count
from process start, and 0 naturally means "nothing pending".

### Fields

`first_at_ms` must be separate from `due_at_ms`: the latter is pushed back by every
registration, the former is written once by the registration that turns the gate from clean to
dirty. Without it, "the host keeps editing" would mean "never settle".

## `SettleLease`

Why "mark plus `Drop`" instead of a consuming `complete(self)`: settling has a dozen early
returns, and only "really ran to completion" may clear `dirty`, only "abandoned midway" may back
off. Recording the result on the lease and letting `Drop` release uniformly means a newly added
return can never forget the release.

## `WorkspaceTracksStamp`

Why these four: they are, respectively, "the published timeline changed", "the region table
changed", "the host geometry changed" and "the host inventory content changed". These are
exactly all the inputs `workspace_timeline_locked` reads when it computes `tracks`; with one
missing, the track-row table stays stuck on its old value after that kind of change.

## `InstanceStorm`

Why an explicit struct: the three quantities each have their own meaning; scattered across
three atomics nobody could say which one was already reported. The whole value of this reading
is "one line per storm".

- `baseline`: the instance count when the wave **began** (= the last stable number). Using "the
  last observed number" as the baseline would count the first 48 instances of the same wave as
  "already built", so `created` would report "how many were added in the last segment" and
  `elapsed_ms` "how long the last segment took". The field line `created=105 elapsed_ms=1016`
  came from exactly this (it was really 49 in 7.5 s plus 52 in 17.5 s).
- `wave`: within one session instances are built in two rounds (open project, rebuild after a
  host undo) and the two rounds differ in cost by 2.2x (150 ms per instance vs 336 ms). Without
  a wave number the two readings look alike and the logs cannot tell which round got slower.
- `first_created_at`: arrival time of the first `create_playback_region` of the wave. "First
  observed count change" is not usable: when 52 items are pasted, the count going 55 to 109 is
  only seen in one observation at the next `publish_host_audio` tick, so `started` and `since`
  coincide and `elapsed_ms=0` (the original field value). Instance building really starts at the
  millisecond of the first host callback, so the timestamp must be registered in the callback.

## `DocumentSession` fields

The lock-order warning stays on the struct in the source. The rationale of the individual
fields is collected here.

### `clip_ids`

The authority is the region key itself; the clip id derives from it (`ara-region-{key}`, see
`ara::mapping::MappingIdentities`). The table only records "key -> id in the current timeline"
for reverse lookup, and **absence is not an error**: `clip_id_for` recomputes it with the same
formula. Three call sites used to treat absence as fatal (`missing assigned clip identity` and
so on), while `clip_ids` is rewritten wholesale only in `end_editing`, so every render in the
window "region assigned, identity not recomputed yet" failed.

### `region_items`

A snapshot table: `Mutex<Arc<..>>`, readers lock and clone once (nanoseconds) and never hold
the guard across another lock or call. `ui_tracks` and `region_items` used to be held in
opposite orders by two paths (`present_host_inventory`: ui_tracks then region_items;
`publish_host_audio`: region_items then ui_tracks), forming a three-lock cycle in the dense
window of 109 instances. Turning "read a table" into "take an `Arc`" leaves the lock only inside
that one clone, so the cycle cannot exist structurally.

### `authorized_takes`

ARA only authorizes the PCM of the active take (measured on real hardware). When the host
inventory rebuilds the take list (`sync_host_takes`), only the take whose GUID equals the
recorded one may carry the authorized media; the others must stay source-less.

Why record the GUID instead of "the active one": after the user switches the active take in
REAPER the record is only updated when the ARA model claims again. In between the old PCM must
**not** be reused, otherwise the previous take's samples get attached to the new take, which
is an inaudible error (render reads the same `source_path`). When in doubt, do not attach: a
source-less placeholder is visible.

### `authorized_sources`

GUID equality is the strongest identity criterion, but when the user swaps the active take for
another take of the **same file** (duplicate take, take switch) the GUID changes while the
content does not. The same file path then proves "the same authorized PCM", and
`sync_host_takes` can attach it safely instead of showing a placeholder for a clip that has
audio.

The boundary must not loosen: this only falls back to the PCM ARA already authorized. An empty
or unreadable path still means "do not attach" (a placeholder is visible, a wrong sample is
inaudible).

### `source_states`

Why it exists: "the source is temporarily unreadable" and "the source was never read" used to be
one thing in the implementation. `refresh_source_pcm` deleted the published PCM whatever the
reason and then re-read "if readable". So the host revoking sample access once (background,
undo history, the host tidying its caches) meant losing the audio **permanently**; recovery
only depended on "the host remembers to send enable again", and when that callback was lost
that was the end.

With the state recorded, published PCM is replaced only when the source is destroyed, when the
content version changed and the new version is ready, or when the document closes. Every other
temporary unreadability is only a state change.

### `readiness`

`audio_sources` is private data of `ModelHandle` that the document cannot see, while the
verdict is needed by `ensure_loaded`, `ara_render_input` and the diagnostics bundle. Having the
model write a reading after each source change is the only channel between them that needs no
back reference.

Why `None` equals the legacy behaviour: sessions that ran no source callback (test fixtures,
geometry-only sessions) must not be judged not-ready because "it was never computed"; that would
turn unknown into negative, the class of error this round fixes.

### `graph_ledger`

Local patch (T8). The bridge keeps the ledger on the `ControllerAdapter`, while the diagnostic
path is on the document side. The `document_controller` closure runs once per model built; the
model takes over the handle there and stores it here, a channel without back references. When
absent it degrades to an empty ledger (the ledger is pure observation).

### `host_folder_children`

Track ids whose parent comes from the REAPER folder structure. The parent/child edges of these
tracks are decided by the host and private groups must not rewrite them, otherwise one project
would have two parent/child relations: the user changes grouping in REAPER while the plugin
shows another, undiagnosable.

Why only tracks "with a parent" and not "every track the host presented": the host inventory
carries both track identity (GUID <-> id binding) and folder structure. A track for which the
host gave **no** parent (an ordinary track outside any folder) does not mean "the host says it is
root level"; there is merely no edge. A private group may still put it into a parameter group.
Counting the whole inventory as authoritative would silently disable the user's private groups.

### `split_media_from`

Why: a host split does **not change the audio source**; both halves point at the same file. The
parent segment is already ARA-authorized, so the right half can show the waveform at once
without waiting for the host to allocate a region for it. Without it, after a split the right
half stayed on a "waiting for REAPER to provide audio" placeholder (reported by users).

Why not reuse `split_parents` from the atlas era: that lineage serves **parameter curve**
inheritance, with key and lifetime tied to the parameter authority; media derivation is a
display-layer matter. Sharing one record would let cleanup of one silently affect the other.

### `pending_since`

It used to be needed because "waiting for the host to finish audio allocation" was an
**absorbing state**: an item without `source_path` that is not a folder parent showed "waiting"
forever, whatever the user did. The timestamp was recorded to turn it into `unavailable` with a
reason after 2 s.

Why it no longer decides the state: that terminal state expressed "we did not observe it this
round" as "the host will not deliver", an assertion we cannot prove. Once the identity chain of
the display side broke once, all clips were covered with the same sentence (users saw "whatever
the situation, every clip is waiting"). It now answers only "how long we waited"
(`wait_seconds`); the state is always `pending`.

### `skipped_regions`

Previously only `log::warn` was written, so MIDI and zero-length items **vanished silently** in
the plugin: the user saw "I do have this segment" and the UI showed nothing, with no hint.
Recording it lets the payload carry "N segments not shown (host data cannot be mapped)", so the
user at least knows what to check.

### `last_diag`, `last_item_map`

`last_diag` carries the print time because deduplicating only on change left a steady-state
project with not a single diag line for a whole session, exactly when it is needed. Now: print
on change immediately, otherwise one line every 10 s.

`last_item_map` is separate because the two lines describe different tables (the assembled
spans and the identity-chain counts); one changing does not imply the other changed. A shared
slot would let one line push the other out and break both dedups.

### `presentation_dupes`

Why a document-level reading: "the same host item drawn as two clips" is a fact of the
**presentation layer**, while the render timeline (`timeline`) always holds only one. All
diagnostic readings used to read the render timeline, so the problem was invisible in logs and
four rounds of investigation circled around "why does the real clip have no source". With the
number in `diag_line`, the surplus clip is countable in the log.

### `ui_inventory_stamp`

Why document-level and not per instance: `ui_tracks` and `render_facts` are document-level
shared state and the sampling result is written into the `document`. Any instance calling
`ExtensionOwner::refresh_ui_inventory` hits the same cache, so "who sampled" and "who needs it"
are no longer separated (with several instances only the first one holding a new token really
enumerates, the others return early).

### `ui_inventory_sampled_at`

Why it must coexist with the token: the token is based on `GetProjectStateChangeCount`.
Direction (reverse) is a **take-level** property and the host does not necessarily advance the
project change count for it; with only the token an early return would skip even the sampling
for "reverse take" (`render_facts` not updated, so the render input is not invalidated, so the
waveform changes and the sound does not). After `FACTS_REFRESH_INTERVAL` a resample is
**forced**, so every take-level change must pass this early return; the cost is pinned to a low
frequency (see that constant).

### `host_audio`

It used to be a field of `ExtensionOwner`, and its only writer was a side effect of "some
inventory enumeration": whoever enumerated wrote its own copy, and the enumeration **returns
early** when the content did not change, so the reading was computed and then thrown away. The
GUI reads the **editor instance's** copy, which may never have been the enumerating writer.
Moved onto the document there is a single writer (once per tick) and readers always get the
latest.

### `binding_solve`

`assigned > 0 && bound == 0` has two causes (we have not finished computing / we computed but
nothing matches) with opposite handling. `None` means this generation had no successful solve;
it must be distinct from "solved to 0", otherwise the normal intermediate state during loading
would be reported as "the regions the host allocated do not match the clips".

### `connecting_since`

`Connecting` means "instances are still arriving". If it lasts beyond
`CONNECTING_WATCHDOG` it is not "still arriving" but "stuck", and the UI would show
"connecting k/n" forever, a lie that **looks like it will heal itself**. After the timeout it
degrades to `AwaitingBinding` ("regions arrived, we have not bound yet") and says so once.

### `param_history`

Document-level because one host Ctrl+Z affects the whole project, and undo data is the
**document-level** edit authority. Hanging it on instances would make 53 instances each keep a
copy and each judge "did the cursor move".

### `render_facts`

`render_epoch` used to have a single writer, the **fade length**. After the host reversed a
take (or changed channel mode, or enabled a looped source) all five components of
`PreparedVersion` stayed the same, so `prepare_job` / `prepare_offline_until` judged "already
up to date" and returned early, and kept playing the old forward audio. Users saw "waveform
updated, sound did not, an edit fixes it" (an edit is the only manual way to advance
`PreparedVersion.edit`). See `host::geometry::RenderFacts`.

### `empty_rounds`, `empty_since_ms`, `empty_reported`

`RenderOutcome::Nothing` is the **normal** case: while the user drags a clip for a few seconds
the host publishes an empty model every few hundred milliseconds (`item map: attached=2
unbound=1`, `renderer assignment regions=0`). So a flash must never leave a trace, while a
**lasting** emptiness is abnormal and worth one report. These three quantities define that
boundary, once, here.

### `interleaved`

The document is the authority on "which sources this project has" and the only shared owner of
several renderer instances. Putting it on the source would pollute the capture runtime's
`CapturePcm`; putting it on the instance would copy it per instance, which is the cause of
`render PCM budget exceeded`.

### `media_facts`

Display identity used to depend entirely on "do we have PCM this round". The host can revoke
sample access at any time (ARA access is off by default and switched by the host); at that
moment `edit_sources` still holds a copy, but a **new document's** `edit_sources` starts empty.
So "PCM this round" directly decided "identity this round", and one revoke turned **all** clips
into placeholders.

This table separates "we know which source it is" from "do we have samples this round". Facts
only grow and are reclaimed by key only when the region set changes or the document closes.

### `source_failures`

Why separate from `ready`: `ready` means "did ARA redeliver the input" and also takes part in
the host-conflict criterion of `ensure_loaded` (see `editing_session`). Folding "some source
cannot be read" into `ready=false` would report a sample read failure as a "host conflict",
which was exactly the source of the user report "Not applied: Conflict: host changed". So a
separate entry appears on read failure and disappears on success, and
`decorate_host_media_locked` uses it to report the real cause (`source_read_failed`) as the
clip's `host_media_reason` instead of the vague `awaiting_region`.

### `unbound_streaks`

Region-to-item claiming is done in **rounds**: a region not reached in one round is claimed the
next (213 ms self-heal measured on site). Logging this normal intermediate state as WARN makes
every log carry a pile of false alarms that bury real ones. Only after [`UNBOUND_WARN_STREAK`]
consecutive rounds without claim is a WARN worth it, with the streak and first-seen time.

### `region_rejections`

Why a separate table: "waiting for host audio" is the only user-visible state and mixes two
different facts into one sentence: the host **has not** delivered yet, and the plugin
**rejected** the delivery. The latter is an actionable fault, and
`HostAudioState::RegionRejected` was added for it.

Why bounded: it is written only on the failure path; without a cap a host that fails repeatedly
would eat memory. 32 entries cover "cause plus a few repeats".

### `region_rows`

Why not clips: a region only answers "this time range plays which part of the material". Clips
are produced only by `rebuild_timeline_locked`, which is the structural guarantee that "an item
extended by looping is no longer drawn as N segments" (see
`hifishifter_kernel::editor::assembly`).

### `assembly_spans`

Why keep a copy: PCM grants, the media-duration index and the `ara.item-map` reading all must
answer "which ARA source does this item's audio come from", and the answer is on this edge. It
is **not** a second clip set: only row indices, no clips.

### `region_rows_stamp`, `ui_tracks_stamp`

Why a counter and not "read whether the content changed": the two inputs are **two tables**, and
a field-by-field comparison is out of proportion to the question "are they facts of the same
moment". One generation each is enough to answer "is what this assembly round read the same
pair as last round".

### `assembly_consumed`

It answers "did the two inputs read this round move compared with last round". Moved means at
least one may not have caught up with the other, which is the most likely cause of `unbound`
(item already moved to its new position while the region table is old, or the reverse). Not
moved means another attempt would give the same answer: that is the conclusion, so publish (and
warn).

### `assembly_deferred_since`

Why an upper bound is needed: while an item is dragged the inventory can publish a new
generation every 100 ms, so "inputs moved, wait a bit" would hold forever. Without a budget the
UI would stay on the previous timeline until the user lets go, which is much worse than "one
clip missing".

### `assembly_dirty`

Why this flag: assembly has two inputs, the ARA-side region table (written by model callbacks)
and the host-side item inventory (written by the 20 ms timer). There used to be a single call
site (model settle), so **changes of the inventory itself never triggered assembly**. When an
item is copied and pasted in REAPER, the inventory sees the new item first, and the model settle
round may fail to get the new inventory because the host project is changing. The new item then
appeared only as a "source-less placeholder": no waveform, no original pitch line, "waiting for
the host to finish audio allocation" forever, until the next reload (whose model settle carried
the full inventory). Users reported exactly this.

Why "flag plus a single flush point" instead of re-assembling in place: assembly writes
`clip_ids`, while inventory refresh is called from `host_geometries_locked` /
`clip_for_host_item` (both holding `clip_ids`, and `std::sync::Mutex` is not reentrant) and may
also be called from paths holding `transaction`. Re-assembling in place made two `bound` test
cases hang forever. The flag separates "should re-assemble" from "can re-assemble now": writers
of the inputs only set it, and the real re-assembly happens only at a timer / settle point that
holds none of the related locks.

### `ara_model_seen`

`rebuild_timeline_locked` runs after every inventory refresh, and the inventory can arrive
before the ARA model (host loading a project, test fixtures stuffing `ui_tracks` by hand). The
region table is then empty and the assembly would only give a pile of placeholders without
source windows. **This flag is the criterion of "does this timeline belong to me"**: when the
model was never delivered, the already published timeline is left alone (otherwise "everything
exists in the host and nothing in the plugin").

### `pending_content_invalidation`

Why not `clear_renderers` at once: it takes the document transaction, advances `revision` and
walks all owners, yet it was called **one by one** from `create/update/destroy_playback_region`;
pasting 52 items was 52 global invalidations. Worse, every one advanced `revision`, so any
in-flight host enumeration was **bound to be cancelled midway** and back off to 2 s, and what it
cancelled was exactly the inventory that says "where does the new item bind". The user saw "the
host freezes for a long time after pasting a batch of items".

Callbacks only `fetch_add(1)`; the real invalidation is a single `swap(0)` at `end_editing`
settle, with the view timer as a per-tick backstop (covers the project-load path where callbacks
do not happen inside an editing session).

### `ui_geometry_model`

REAPER builds one instance per playback region, and one structural edit made 53 instances each
see "this instance's geometry cache changed" (that criterion contains the model), so the
document-level generation was advanced 53 times. Field reading: 2031 projection epochs in 6
minutes, 306 KB/s downstream, while the user did nothing. The document-level generation must
advance only on **document-level facts**, once per model generation.

### `presentation_revision`

Why not reuse `ui_geometry_revision`: its meaning is "the geometry of the host inventory
changed", while the three situations of that round of user reports **do not change the host
geometry**:

- after pasting, assembly published new clips (the geometry was in the inventory long ago; what
  changed is media identity);
- the host re-granted sample access and the source went from Revoked back to Published
  (re-read of the same generation, identical PCM);
- a host write-back succeeded and fades need re-projection (fade length does not advance
  `GetProjectStateChangeCount`).

Reusing the geometry generation would turn "geometry unchanged" into "no redraw needed", and
those are exactly the cases that need a redraw: the user saw "newly pasted clips keep waiting
for host audio until the project is reopened".

Why an atomic and not a bool: `refresh_ui_geometry` is a read-compare-project-write-back loop
and must remember "which generation did I project" after a successful projection. A bool only
expresses "dirty" and cannot answer "is the one I projected the latest"; a new generation that
arrives during the projection would be swallowed silently.

### `resynced_geometry`

The view should be rebuilt only after geometry **really changed**. Without this reading every
`workspace_view()` (diagnostics, private groups, inventory refresh) would rewrite the parameter
array, and "reading the workspace once" must not change the fingerprint a pending edit depends
on (a concurrent automatic apply would judge "workspace changed").

### `model_settled`

Why separate from input availability: it used to answer three things at once: model settled,
input usable, can render. `revoke_snapshots` (a **temporary** PCM grant revoke) also pressed it
back to `false`, so a render job that had run for hundreds of milliseconds read "not ready" at
its exit and reported `Conflict: host model changed` (code 17): a finished product was judged a
conflict, the snapshot was not published, and waveform and sound vanished together. Field case
E6 was exactly this: a temporary event unrelated to the job.

The only writers, all in this file: `prepare_renderers` sets true, `clear_renderers_locked`
sets false, `mark_model_unsettled` sets false (the first mapping failed and no usable timeline
exists at all). The third is not an input problem; it is "the model never grew".

Readers ask "can we re-layout and publish from the current model". `input_verdict()`
(`AwaitingSamples / AwaitingRegions / Ready / Degraded`) answers the other half; neither
impersonates the other.

### `model_rounds`, `model_callbacks`

Why this is the key reading: every `end_editing` round runs one document-level settle, and the
settle is a fan-out that does the work "once for all 105 instances". On site, 52 pairs of
`beginEditing` / `endEditing` meant **52** settle rounds of about 55 ms each, which is the whole
3.2 s freeze. With these numbers in the log, "is settling per instance or per document" no
longer needs reading source: the target is `rounds=1 callbacks=52`, today's reading was
`rounds=52 callbacks=1` x 52.

The two numbers together say how well coalescing works: rounds far below callbacks means
coalescing works; equal means every callback runs document-level work.

### `generation_seq`

After a settle every instance must resolve host geometry again (`resolve_placement` /
`geometry_revision` / `geometry`, all real host calls). The old implementation had the **settling
side** do it per instance (the owner loop at the end of `prepare_renderers`), so "one instance's
`endEditing`" did it for **all 105 instances**: 52 rounds x 105 x 4 to 6 host calls, about 27 000
calls, all within the 3.3 s when the host message pump was stalled.

Now the settle only advances this cell (one atomic write), and every instance refreshes its own
copy on its own worker, deduplicated by generation, so the fan-out is O(1) atomic writes
independent of the instance count.

### `workspace_tracks`

Why a cache: `ara_render_input` needs only `workspace_timeline_locked().tracks`, but that
function clones the whole published timeline, re-projects host mutes / take facts / music
context and solves the whole parent chain. One `apply_workspace_edits_with_progress` did it for
**every** playback instance (52 in the reference project), so that transaction was held for
**seconds**, and it is exactly what every blocking lock wait on the host thread waits for.

Why caching is valid: it depends only on four **generations** (published timeline, region table,
inventory geometry, inventory content). Any change of the four mismatches `stamp` and recomputes,
and those changes accompany a model settle anyway (the moment `prepare_renderers` refreshes it).

Why not "never invalidated": without the generation check it would be "whatever is read first
stays": after the user adds a track in the host the new track would never enter the render view
(`track` not in the table, so its clips are dropped as ownerless leftovers). That is worse than
slow.

### `samples_access_granted`

Separates "the host has not delivered regions" from "regions exist but sample access is not
open", which call for different actions by the user.

### `editing_session`

Why separate from `ready`: `ready` means "did ARA redeliver usable input" and is pressed back to
`false` by **any** content change, while "the host is editing" is another matter. They used to
share `ready`, so every real change inside a session was judged "host conflict" by
`ensure_loaded` (user report: every edit flashed "Not applied: Conflict: host changed"). With
this flag a not-ready window inside a session is recognised as a **deferral** rather than a
conflict: it converges with `endEditing` by itself, needs no user action and must not report an
error.

### `editing_since_ms`

The bool answers "in a session"; this number answers "for how long", the only basis on which the
plugin can decide on its own "the host will not close this" (see
`request_settle_if_overdue`). They are separate because the bool is read on the audio thread and
this number only off it; different semantics, different readers.

### `model_dirty_since_ms`

`ModelHandle::model_dirty` is a bool private to the model thread, invisible to the plugin side,
while "dirty for how long without a flush" is the criterion of the second dead end (when the
host neither sends `endEditing` nor `notifyModelUpdates`, the only flush entry is never reached).

### `forced_edit_close`

Why a **request** and not a direct call: the bridge's `PluginRuntime` is owned exclusively by the
document controller and is not `Send`/`Sync`; calling it directly from the view timer is
undefined behaviour. This atomic is the only channel between them: anyone may set it, and the
controller consumes it at the entry of the **next callback of any kind**.

### `model_settle_pending`

`model_settled` can only be set true by `prepare_renderers`, which only does `try_lock` on the
host thread. Leaving empty-handed when the transaction was not obtained would keep rendering at
`model-not-settled`; this cell records the pending work and the 20 ms tick
(`service_render_retries`) retries once.

### `pending_host_resync`

Why document-level: when batch pasting, 108 instances each get one `setActive`, and doing a
synchronous full track-tree enumeration in each would be O(N^2). Only register; the next tick of
the structure gate merges them into one inventory refresh plus one `HostResync` notice.

### `last_content_change`

`ready == false` has two completely different sources: the host is inside an editing session
(already expressed by `editing_session`, converges for sure), and the host changed content and
then **does not close** (no `endEditing`, no `notifyModelUpdates`). The latter used to be
permanently rejected by `ensure_loaded` as "host conflict", so users saw `Conflict: host
changed` on every action and the window never came up. This time stamp separates "just changed,
waiting for the host to settle" from "really no usable input".

### `render_epoch_window`

"Render never stops" was **completely invisible** in logs: every invalidation advanced only an
atomic counter while recomputation happened on another thread, so a defect like "some criterion
treats every tick as a change" could only be found by reading code. This records just the count
inside one window and emits one WARN above a threshold.

### `host_meter`

Why on the document: the scale points of the Tempo Map need the host axis: the 0-position point
**must** carry the time signature explicitly (frontend `effectiveTimeSignatures` depends on it)
and each point needs the BPM. The scale projection runs in `workspace_timeline_locked` (on
`DocumentSession`), which cannot read the per-view `ProjectState`.

### `host_tempo_map`

A **document-level** musical fact (one per project), not a property of some renderer; the
projection cache (`musical_projection`) and `host_meter` are also on the document, and the three
must share one source, otherwise the cache key would miss tempo-map changes.

### `pending_archive_restore`

Why on the document and not on the owner: `beginRestoringDocumentFromArchive` arrives **before
the model graph is rebuilt** (ARA restore order: archive first, then the host redelivers the
model). At that moment possibly no renderer is bound and `renderer_owners()` is empty, so the
payload must live at document level and be handed to the owner's existing merge path when
`prepare_renderers` settles.

Why reuse the owner's `pending_restore`: the merge semantics (reconcile, identity rebinding,
conflict judgement) are already fully implemented and tested
(`ExtensionOwner::merge_pending_restore`). The archive channel is merely **another source**, and
there must not be a second implementation; two implementations drift apart sooner or later.

### `last_merged`

One host Ctrl+Z hands the same component state to **every** instance (52 on site), and the
component state is **trimmed per instance**: in a 52-item project each playback instance carries
only its own few roots. So "who merges first" decides what the other 51 see; as long as their
payload is the same user data as the one already merged, merging again is pure repeated work (a
whole `EditState` clone, enumerating host items, re-synthesizing all root tracks, advancing
`render_epoch`).

Why it carries the revision and not only the digest: "the same payload" does not mean "the
current state is still that". The user may have drawn a line between two deliveries, or another
instance merged other roots. With the `edits.revision` at merge time the criterion becomes
**provable**: if the online authority has not changed by a byte since that merge, merging the
same payload again must give the same result (the merge is idempotent for itself), so skipping it
loses nothing. Once the authority moves, the watermark mismatches and the merge proceeds as usual.

### `archive_merge_next_attempt`

The merge is retried on workspace snapshots (every 33 to 400 ms) while the failure reason is
"the host graph has not grown yet", which takes hundreds of milliseconds to seconds. Without
backoff an O(curves) rebind would run on every frame in the waiting window.

### `archive_merge_input_stamp`

Why backoff cannot look only at time: the reason for the backoff is "the host graph has not grown
yet", which is **state**, not a duration; once it changes the reason for the last failure is
gone. A clock-only backoff produced "the graph is ready but we still wait for the next 1 s
window": reopening a 52-item project, the archive was judged "graph not grown" at 07:53:18, the
graph landed at 07:53:18.567, yet the merge only happened at 07:53:49, and in those 31 s the user
saw a timeline with **no edits at all**.

When the decision inputs change, retry at once; otherwise back off as usual (the backoff blocks
"an O(curves) rebind on every frame").

### `adopted_tracks`

Why this table must exist: the inventory scope is "own track + folder descendants"
(`ui_folder_tracks`), while `create_host_track` inserts the new track **after** the anchor, which
makes it a **sibling** of the own track. A sibling is not in "own track + descendants", so the
new track really exists in the host but the plugin **by construction** never sees it. This is not
a refresh timing issue: no number of `refresh_host_transport` calls makes it appear.

Why register and not widen the enumeration scope: widening would let every instance see the
whole project, conflicting with the standing rule "each instance serves only its own regions".
The registry expresses "whoever created it is responsible", the only correct semantics.

Why no automatic pruning: after the user deletes a track the leftover GUID cannot be found in
the tree, costing only a linear scan per round; and "this round's enumeration happened to fail"
cannot be told apart from "the user really deleted it" on the plugin side, so one wrong prune
would make a live track disappear for good. So there is only a cap (oldest dropped), no
automatic deletion.

### `in_edit_session` (G5)

Why it is the criterion: the SDK states explicitly that **a restore session is conceptually an
editing session** (`ARAInterface.h:2938-2943`). So "the payload arrives while we are inside an
editing session" is authoritative evidence that "this is an undo/redo", and in that case it
**must** overwrite the online state.

### `pending_partial_restore`

Why not reuse `pending_archive_restore`: that path goes through `apply` + `merge` for a "whole
document state replacement", while a partial payload **deliberately** carries only a part (for
example the parameters of a single modification); going through that path would overwrite other
state with empty values. Here only a **by-key merge** happens: whatever the payload carries
overwrites.

### `archive_cache`

The host may call `storeDocumentToArchive` before the model graph is ready (autosave during
loading, project close). `encode_archive` used to return `host graph not ready` directly; the
host then took the plugin archive as failed and all edits were lost when the project reopened.
Now when `ready == false` this snapshot is returned, and when a restore arrives one is written
first, so "save after restore but before merge" cannot overwrite the edits with nothing.

### `archive_reading`

Why separate from `archive_cache`: that field is **data** (to be handed back to the host
unchanged), this one is **evidence** (was the channel called, how many bytes were handed back,
when did the merge happen). Mixing them would mean changing evidence while reading data.

### `inventory_incomplete`

Why reversed semantics: `DocumentSession` is built with `..Default::default()` and "inventory
usable" is the normal case; a default-false "incomplete" flag avoids a hand-written `Default`.
The enumerator sets true at entry and false on reaching the end successfully.

### `structure`

Why document-level: the settle input is "the union of all owners' scopes"; any owner doing it
once re-reads the whole project. `remap_and_log` used to be called per owner, so one settle meant
53 complete enumerations; and the heartbeats of 53 instances each cleared the shared sampling
time, so every enumeration really ran to the end. The 185 `inventory.aborted` lines and the 100
per second resumes on site were remnants of this chain.

Why registering and settling must be two methods: registering happens in **every** per-item /
per-instance host callback (105 times in one delete storm) and settling is **document-level full
work** (enumerate the whole project). One merged method is `O(N^2)`; see [`StructureGate`].

### `baseline`

Why a separate layer: derived values used to live in `edits.params` /
`timeline.params_by_root_track`, so "analysis finished" and "the editor posted back" overwrote
each other, and users saw parameter lines randomly revert. Here there is a single write entry
(`publish_baseline`), and the display is always derived from it.

### `update_emitter`, `modification_handles`

The host only stores the parts "it knows changed". A host storing only increments would lose
data when the plugin never notifies; ARA restates in three places of
`ARAModelUpdateControllerInterface` that notifications "must be sent reliably"
(`ARAInterface.h:2098-2099` / `:2116-2117` / `:2144-2145`). The plugin used to **never** call
it (`mark_*` appeared 0 times in production code). Notifications are delivered by **host
handle** (the bridge looks up `ARAAudioModificationHostRef`), while plugin state is indexed by
persistentID; `createAudioModification` / `cloneAudioModification` are the only moments a handle
is available. Both directions are stored: notifications need persistentID -> handle, and the
write side of partial archives (`StoreFilter` only gives handles) needs handle -> persistentID.

## `parse_region_key_from_clip_id`

The clip id derives from the region key (`ara-region-{key}`), so it is self-describing. The
`clip_ids` cache is rewritten wholesale by `remap_and_log` while region allocation happens
before it; in the window between the two a cache lookup misses. Parsing the key straight from
the id gives the same value as a cache hit. The old position-derived ids (`ara-clip-{N}`)
cannot be reversed, which is exactly why they were replaced.

## `MusicalProjectionKey`

Why the host reading is in the key: BPM / time-signature changes do not go through settings
writes, so keying on the settings generation alone would leave the host axis of the Tempo Map on
the old reading.

Why the tempo map is in the key too: the multi-point tempo map the host gives through ARA is a
reading **independent of** the single-point `host_meter` (which comes from the VST3
`ProcessContext`). If it changes while the key does not, the projection keeps using the old
speed: after the user changes the project tempo the bar grid in the plugin would not move.

## `baseline_tests::a_view_carries_the_arrays_it_describes`

The old implementation stored baselines by fingerprint, so "the one the editor read" and "the one
looked up at commit time" could differ (not in the cache at all, evicted by the next read, or
from another session). Now the baseline is delivered with the view and cannot miss. It does not
build a `DocumentSession` because `workspace_view` needs the host timeline delivered (a
document-level fixture); the test pins **type semantics** only.

## `RenderTicket`

Why three counters and not the projection fingerprint: the render input is built by
`ara_render_input` from the **document itself**, independent of "what the editor read", and every
document-level change that invalidates the input advances one of the three: parameter write /
undo advances `edit`, host model settle advances `model`, geometry / content invalidation
advances `epoch`.

The old implementation used "the ticket the editor read last" (`loaded.edit` /
`loaded.view.projection`) as the guard, so **every parameter write made the next render a
certain Conflict**, while writing parameters is the very thing that requests a render. The ticket
must be taken by the render entry itself.

Why there is **no** `scope` slot: it used to be the document-level `scope_revision`, so "an
allocation change of any instance" made this instance's finished result superseded at the end;
in a 52-instance project this meant **concurrent instances invalidating each other's products**,
a whole neural synthesis computed in vain. This ticket answers only document-level questions;
instance-level questions ("is this allocation still mine") are answered by each owner's
`assigned_regions()` and `assignment_revision` (see the per-owner re-check at the end of
`apply_workspace_edits_with_progress`, and the requirement of `record_prepared` that the result be
"of the same generation as the input").

### `RenderTicket::input`

`model` advancing only says the host moved to another model generation, not that **the input this
job read** changed. The field case `Conflict: host model changed during automatic apply: model
was 12->13, edit 107->107, epoch 42->43` was this: edit unchanged, input unchanged, just a host
structure jitter. Reporting it as code 17 makes the status bar report errors repeatedly and
turns a job that only needed a re-layout into a user-visible failure.

## The render job exit criterion

Why not "ask `model_settled` once more": see the note at the exit of
`apply_workspace_edits_with_progress`. That bool can be pressed by a temporary event **unrelated**
to the job (the host temporarily revoking the PCM grant for 1.4 s), so a finished product was
judged a conflict, the snapshot was not published, and waveform and sound vanished together. The
question the job really needs answered is "does what I computed still correspond to the version I
read", which is the ticket semantics and is more precise than any bool.

Why `model` is its own class: only a change of the model component says the host moved the model
to a new generation **during** the job; that is the one failure where "taking a new baseline does
not necessarily converge" and it is worth reporting to the user (code 17). A change of `edit` /
`epoch` only means "this version is void", and one re-layout fixes it.

## `DocumentSession::host_query_transaction`

Why the criterion is "is this the host thread" and not "which call site": the old implementation
used a thread-local switch (`HostQueryScope`) by which the caller declared "I may skip this
tick". The same function then had different semantics per call site, and missing one degraded to
blocking; `endEditing` and `setActive` were exactly the two host callbacks that were missed.
`crate::host::on_host_thread()` answers the same question but as a **fact**, not a declaration:
ARA callbacks and the host tick thread carry the role, the editor actor and background threads
do not.

Why the host thread must not wait: once the host thread (its message-pump thread) stops on this
lock, any "post to the host thread and wait in place" by the lock holder never returns. The field
shape was `[host] marshal timeout kind=hfs-embedded-editor waited_ms=250`, and the user saw "the
host freezes after pasting a batch of items". A host query is a **retryable reading**: failing
to get the transaction means someone is editing the document this round, and the next tick will
do.

Why other threads still wait: write-back paths (import / split / clipboard) **depend** on getting
the new geometry back synchronously; "give up if unavailable" there would make a successful
write-back look failed. They run on the actor / command thread, and waiting for a short 20 ms
class transaction is the normal cost.

## `DocumentSession::publish_source_read_result`

Do not republish the same content generation: every time the host re-grants sample access (play
start, foreground restore, resync) the plugin **re-reads** the source. What comes back is the
same generation (`version` only advances when the host notifies a content change), but advancing
`editor_audio_revision` indiscriminately changes the fingerprint, queues a re-render with
identical output, and the status bar "rendering" flashes at each play start (measured in REAPER).
A same-generation re-read is idempotent: keep the PCM at hand and only fix the reading state.

The presentation revision must still advance on a same-generation re-read: the UI wants exactly
this one (a source back from Revoked to Published should turn the placeholder into a waveform at
once). Without it the log reads "re-read the same content generation 0" and the clip stays
pending. A read failure must reach the UI as well (`source_read_failed`), otherwise it is only
seen at the next geometry refresh, by which time the user has taken "still waiting" as the
conclusion.

## `DocumentSession::same_pcm_generation`

Why the content-generation fingerprint: the `version` contract is "the host always notifies when
content changes", but the existing convention (`refresh_source_fingerprints`) already admits the
fallback shape "generation unchanged but content rewritten in place"; deduplicating only on
version plus geometry would swallow it (the shape of the late-PCM test
`late_host_pcm_refreshes_existing_editor_without_model_change`: same version, different content,
must publish as usual). The fingerprint is shared with the key refresh
(`render::source::source_content_stamp`), so the two never drift.

## `DocumentSession::collect_item_rows`

The inventory itself is the cache (`ui_inventory_stamp` manages its generation); storing another
copy would only add a "two caches out of sync" failure mode. Deriving from the same inventory on
every call keeps the assembly consistent with "what the user sees in the host right now".

## `DocumentSession::note_presentation_changed`

Why assembly publishes call it: the clip set / media identity the assembly produces is the first
source of the editor's presentation. When it changes while `ui_geometry_revision` does not (the
inventory enumerated the item long ago), the old implementation let `refresh_ui_geometry` return
early, so a source-less placeholder already drawn on the canvas was never upgraded to a clip with
a source. That is the broken link behind "after pasting, it keeps showing waiting for the host to
finish audio allocation".

## `DocumentSession::flush_pending_assembly`

Why `try_transaction` and not blocking: the callers are the 20 ms UI timer and the host
write-back path; blocking while a background actor holds the transaction would stall the very
host pump it waits for (see `try_transaction`). Not getting it leaves it to the next tick; the
flag is still set.

Why keep the flag when the transaction is unavailable: "not assembled this round" is not "no
need". Clearing it would lose a real input change permanently, the class of defect this function
exists to eliminate.

Why a changed clip set bumps `revision` directly: `clip_ids` is the only identity projection in
the assembly product (region key -> clip id); once it changes, readers must re-read (the editor
decides "reload?" by `revision`, rendering decides "is the published snapshot still right?" by
it). Without it the UI would keep showing the previous assembly's clips, a symptom identical to
"did not re-assemble". It is not `clear_renderers` because this function holds `transaction`
and that entry takes the same non-reentrant lock; only the "version advances one step" half is
needed: the published snapshot stays audible and the next `prepare_job` recomputes on the
version mismatch.

Why `note_presentation_changed` is unconditional: an assembly publish means "the clip set /
media identity the editor should see changed". Advancing only when `clip_ids` changes would miss
the worst class: **clip set unchanged, media identity changed** (placeholder -> has source). That
is the shape of being stuck on "waiting for the host to finish audio allocation" after pasting:
the id stays `ara-item-{guid}`, and what changes is the `source_path` behind it.

## `DocumentSession::rebuild_timeline_locked`

Why exactly one entry: clips used to have two producers: `ara/mapping.rs` made one per playback
region and `present_host_inventory` made another per host item. Their association criterion was
"all four geometry fields equal and unique", while REAPER gives **a looped-extended** item as
several regions per loop cycle, which never equal the whole item. Those regions then neither got
an item identity nor were absorbed by any merge: the UI showed N extra clips and none of them
could be dragged (write-back reported `no unique directly bound host take`).

Now the assembler decides "which clips exist" and this function is its only call site; the
inventory and ARA sides only write their own **input tables** (`ui_tracks` / `region_rows`).

Details recorded here:

- Model never delivered means leave the published timeline alone: the assembler has only two
  inputs, and without the ARA one it can only give "placeholders without source windows";
  overwriting a real graph with that is much worse than not refreshing.
- Generations are taken **before** reading the tables. The two writers each add 1 to their count
  and then write the table, so "take then read" can only make the recorded pair **older** than
  what was read: the next round is judged "inputs moved" and defers one extra time (cost: one
  20 ms round). The reverse would record a newer generation that arrived during the table read as
  consumed, and that input would never wait for an assembly.
- Why attach once before assembling: the total media duration is a **required** input of assembly
  (the reverse mirror axis and the loop wrap period need it) and has only two sources: the host
  `GetMediaSourceLength` (inventory layer) or ARA `AudioSource.durationSeconds` (region layer,
  authorization-independent, present from the mapping stage). The item side does not know its
  region and the region side does not know its item, so attach once to fill in the reading and
  then assemble for real. `attach` is pure, so running it twice has no side effect.
- "Has a source" must not be downgraded to "no source" by a race. The `attach` above used **this
  round's** two inputs, which are not facts of the same moment: when an item already moved to a
  new position while the region table is old (or reversed), a region that was attached fine
  falls outside the item's **old** rectangle, becomes `unbound`, the clip is written as
  source-less by `clip_for_item(item, track, None)`, and the waveform and original pitch line
  vanish together, leaving only "waiting for the host to finish audio allocation". But "which
  source this item uses" is a **document-level fact**: it does not change because the item moved
  0.39 s. So the previous round's published media identity is borrowed back (geometry still from
  the item; criterion in `assembly::inherit_media`). Those that cannot be borrowed stay
  source-less, because there really is none.
- Fades and snap offsets are inherited in the same place (`assembly::inherit_presentation`). The
  assembly input does not carry these fields (`ItemRow` has only geometry and media identity), so
  "publish a clip" must carry what cannot be derived; otherwise every inventory refresh wipes them
  to 0 and `project_ui_fades_locked` restores them, but that step only speaks when the host
  geometry cache is valid this round, and the cache is exactly invalidated by the `revision` this
  very publish advanced.
- `unbound` is not a conclusion but "the two inputs are not aligned yet". The single criterion:
  **did the two inputs read this round move compared with the last attempt**. Moved: at least one
  may not have caught up with the other, so look again at the next safe point. Not moved: a
  hundred retries give the same answer, which is the conclusion: publish (and WARN). The cost of
  deferring is "the UI sees the new clip 20 to 120 ms later"; the gain is "a 100 ms race is not
  written as a permanently source-less clip". The budget (`ASSEMBLY_RETRY_BUDGET`) keeps dragging
  an item (the inventory changes every generation) from deferring forever. The moved round counts
  as consumed too, otherwise the same generation would be judged "moved" again and the budget
  burned in vain.
- `clip_ids` is written only here; it used to be written by both the mapping layer and the
  inventory layer, so in the "identity upgrade" window the two sides said different things, and
  `workspace_timeline_locked` filtering by id dropped every clip.
- Track-level settings come from the **previous timeline**, not `edits`. Assembly only produces
  geometry; the compose switch / analysis algorithm / volume / mute / solo / private-group parent
  are the **user's settings** and a re-assembly must not wipe them to defaults. This logic used to
  be in `remap_and_log` and ran once at ARA settle; now assembly re-runs after **every inventory
  refresh**, and leaving it there would lose it on every re-run. Reading `edits` would create a
  reverse `transaction -> edits` edge while workspace snapshots go `edits -> transaction`; the two
  crossing is an ABBA deadlock (two `bound_tests` cases hung forever). The previous timeline's
  values are the product of `edits.apply` anyway, so inheriting them is equivalent and takes no
  second lock.
- Writer: projection changed means the pitch caches are invalidated. An assembly publish is the
  **single** common exit of clip set / geometry / source identity / direction / loop, so the
  invalidation point is here, and the read path (`get_param_frames`) no longer needs a comparison
  key (I7). `invalidate_pitch_caches_for_projection_change` only clears roots whose computed key
  differs from the recorded one; in steady state it is one hash plus one comparison, so "the
  inventory republishes every round" does not become "re-assemble every round".

## `DocumentSession::log_item_map`

Why the old line could not answer the question it was added for: the old implementation computed
`max_regions_per_item` from `region_items`, whose writer deduplicates itself (one region per
item), so the field was **structurally always 1** (20 readings without exception). Now it is
computed from the assembler's `spans`, the true "how many regions did one item consume";
`unbound` is real too.

The info line is deduplicated because dragging an item assembles two dozen rounds with
word-for-word identical content; identical adjacent lines are pure noise. The rate-limited WARN
is emitted only when **unclean** (`unbound` non-empty or `multi > 0`): the number of regions an
item consumed and how many fail to attach is the first scene of "pasted clips keep waiting for
host audio", and it took three rounds of investigation to get hard evidence for exactly this
reason. A steady state carries no information and the line would rerun with every inventory
refresh. The two generations are included so that "which input is stale" need not be inferred.

Loop clips get a separate line because an unknown period makes the kernel degrade to "no loop at
all, second half silent", which the plugin cannot tell from "the host gave no audio"; the user
would only think the material is broken. The per-clip reading is deduplicated on "did this
clip's loop conclusion change" (it used to be an unconditional `log::info!`, one line per loop
clip on every settle round). The key carries the id and the period, so a transition such as
"period from Some to None" reappears while the steady state prints nothing.

## `DocumentSession::track_unbound_streaks`

Counting is separate from output because it is a pure state judgement and must be assertable
without a log backend (same technique as `binding_report_is_new`). It decides whether a "normal
intermediate state" gets written as an alarm again. Claimed regions must be reset: otherwise
"fail -> success -> fail" would inherit the old round count and report a fresh intermediate
state as WARN although the region had just recovered.

## `DocumentSession::clip_id_for`

`clip_ids` is rewritten wholesale by `remap_and_log`, while region allocation
(`addPlaybackRegion`) happens **before** that. Any render, commit or projection between the two
finds the entry absent. The window is lowered from "fatal error" to "derive from the key": the
derived id is exactly what the mapping layer gives (`ara-region-{key}`), so the next
recomputation claims it back unchanged and identity stays monotonic and stable inside a session.

## `DocumentSession::encode_archive`

Why document-level and not per renderer: `storeDocumentToArchive` is a **document controller**
callback and the payload should cover the whole document's edits, while
`ExtensionOwner::encode_state` narrows to "the regions assigned to this renderer", which is the
semantics of VST3 component state (one state per component), not of an archive. Why reconcile
first: `TrackBindings` is the authoritative edge of edit ownership, and the archive must carry
only tracks/clips that really exist in the current model graph, otherwise a reload would hold
edits pointing at nonexistent objects.

I3: as long as an **unmerged** payload exists, what is handed back to the host is that payload.
This is the most direct implementation of "never roll back" and decouples "cannot repair" from
"lose data": the in-memory `edits` are **not** the user's data at that point (the payload has not
been merged), and re-encoding them over `archive_cache` would replace the user's parameters with
defaults on disk, which every later host save then solidifies. The criterion is "is there an
unmerged payload", not "did the merge succeed": on success the payload was taken and the normal
path runs, on failure the payload is still there and the host's own bytes are returned unchanged.

Why no hard failure any more: when `storeDocumentToArchive` returns an error the host assumes
"plugin archive failed", and some hosts skip the project state because of it. A graph that is not
ready (autosave while loading, save at close) is not "no edits to store" but "not merged yet";
returning the last good snapshot is always better than making the host drop the whole block.
Why fall back to the last good snapshot and not an empty block: an empty block is a **parseable
empty edit**; the host writes it into the file as "this project has no user parameters" and the
restore side reads a legal all-default state without a single error, which is the last link of
the user-visible "all parameters lost after reopening".

## `DocumentSession::restore_archive` and `restore_archive_with_remap`

Why only stage: when a restore arrives the model graph is usually not rebuilt yet (ARA gives the
archive first and the host redelivers the model afterwards), so there are no tracks to bind and no
renderer to merge into. Staging at document level lets `prepare_renderers` hand it to the owner's
existing merge path.

Why a whole-document archive goes through an empty mapping: ARA only provides
`audioModificationArchiveIDs -> audioModificationCurrentIDs` in **filtered** restores
(`ARARestoreObjectsFilter`, `ARAInterface.h:2322-2333`); a whole-document restore has no such
table because persistentIDs are persistent. It still takes the same remapping path so that when
a host can provide a mapping one day only the call site needs to change and the two paths do not
drift.

I3-2: store first, decode afterwards. The bytes the host gave are kept in `archive_cache`
**before** trying to decode. When decoding fails the `return Ok(())` makes the host believe the
restore worked while memory holds nothing; if the host saves again, the old implementation
re-encoded empty `edits` over the cache, leaving only defaults on disk. Storing the raw bytes
first gives `encode_archive` something to hand back.

Why a decode failure is only logged: the host treats a failure of
`beginRestoringDocumentFromArchive` as "the whole document restore failed": regions stop being
delivered and the UI stays on `awaiting_regions` forever. Losing one set of edits is a local
loss; making the host abort the restore makes the whole project unusable.

Why remapping is needed: persistentIDs are unique only **within a document**, and on
cross-document import the host asks for archive IDs to be mapped to IDs in the current graph.
Without it parameters would hang on a nonexistent key, silently lost, with the symptom "after
reloading the project parameters were reset". Curves are not remapped per modification: the
authority key is (root, param, project seconds), and what a cross-document import must remap is
the **track identity** (handled by `reconcile` through the bindings). In the atlas era curves
under `mod:{old ID}` had to be moved to new keys because curves were indexed per modification;
that representation has been deleted.

G5: record "was it inside an edit session when it arrived". The restore session of undo/redo is
conceptually an edit session (`ARAInterface.h:2938-2943`), the only authoritative evidence that it
**must** overwrite the online state.

Why `restored` is not re-encoded into the cache: between the restore and the merge the host may
save again (even before the graph is ready) and needs "something that can be handed back", which
was already stored at the top of the function: **the host's raw bytes**. Writing a re-encoded copy
has two harms: (1) it went through the revision advance of `restore` and is no longer verbatim
equal to the host's copy, breaking the "hand back unchanged" invariant; (2) it is "our" bytes,
and the host's next save treats it as authoritative: if the merge logic still has a defect, what
gets solidified is our misunderstanding, not the user's data.

Trigger 1, archive arrival: the merge used to have a single entry (`prepare_renderers`) which does
not come again once the host stops settling, so the payload lay in the queue forever. One attempt
is scheduled here: when the graph is already ready (undo, screen switch) it merges on the spot.

## `DocumentSession::workspace_projection_locked`

Why the scale is in the fingerprint: `ensure_loaded` returns early on "version unchanged + same
fingerprint" (`editor/session.rs:819-843`). The scale and scale change points are plugin-owned
states that **affect the render result** (`scale-signature` is in the render cache key) but are
not in the version number; without them in the fingerprint "after changing the scale the early
return holds, so neither reload nor re-render happens". Same reason as `fades`. Why hashing as a
whole is safe: scale point ids are deterministic (`plugin_musical_projection`) and host readings
carry a 1e-6 threshold, so "content unchanged -> same fingerprint" holds and no reload happens
every round.

Why render facts are in the fingerprint too: direction / looped source / channel mode are seeded
into the **clips** by `project_host_take_facts_locked`, and the clips are not in the hash above.
Without them "the host reversed it, the early return holds, so neither reload nor re-render", the
same reason as the scale.

## `DocumentSession::authoritative_restore`

Answers only "the two contexts we know ourselves": the ARA restore session and a host-native undo
group (component `setState` at that moment is the replay of an undo, not "the host gives me back
the one from before"). Why host-side evidence is not written here: "the host just rolled the undo
stack back" and "this payload differs from the online state" are properties of **this payload**,
known only at the moment it is received, so `ExtensionOwner::restore_state` judges them and writes
`EditState::arrived_in_host_replay`; putting it here would make "may the document overwrite now"
an answer that drifts with time. Payloads arriving at other times are treated as gap filling: they
may be **older** than the online state, and overwriting would roll back.

## `DocumentSession::adopt_track` and `unadopt_track`

`MAX_ADOPTED = 64`: a user rarely clicks create-track dozens of times in one session, and the cap
is also a hard bound against unbounded growth in long runs.

Why explicit unregistering instead of "let the next enumeration drop it": the adoption table is
an input of the **enumeration scope**. A GUID of a track that no longer exists costs only one more
linear scan, which is harmless; but a registration of a "commit failed yet left in the table"
would enumerate a **half-built track** in the middle round and an extra row would appear on the
timeline out of nowhere. Explicit undo completes "undo" in the same request as creation and leaves
no window.

## `DocumentSession::begin_pending_import`

Why dedup: receipts can be re-posted (media document reopened, view reconnected); registering the
same item twice only doubles `rounds` and reads as two events.

Why blocking on the lock is fine: this is a **write**. Once a registration is lost the import
never promotes and the user receives `import_stalled` 60 s later although the item is in the host,
so waiting is preferable. Waiting is affordable because the lock is a **leaf**: its holders (such as
`take_resolved_imports`) only compute, take no other lock, do no I/O and post nothing to the WebView.

## `DocumentSession::publish_pending_imports`

`claims` is a parameter and not fetched itself (see `ImportClaims`). The constraint is
**structural**: the function takes no `DocumentSession` table lock, so "calling it inside a locked
scope" cannot become a self-deadlock. The `[import] ready` line pairs with `[import] pending`:
nothing else observes between them, and on site the difference of the two lines is the only way
to judge the host's pace.

## `DocumentSession::take_resolved_imports`

Why the three steps are under one lock hold: "reported but not struck out" would emit
`import_ready` again for the same import in the next round and the frontend would normalise again
(a user who ticked "normalise after import" would get a stack of gain). `None` means the ledger is
held by someone else right now: nothing was done, the next publish retries.

Why leave if the lock is not obtained: reconciliation is **opportunistic**: every ARA publish and
every inventory refresh brings another. The ledger can only be busy for two reasons: (1) another
thread is writing it (fine at the next tick); (2) we hold it ourselves (a defect, but it must not
show up as "hang the host"). Both lead to the same conclusion: do nothing this round and leave one
attributable line.

## `DocumentSession::ui_tracks_snapshot`, `import_claims`

Readers need only one lock plus an `Arc` clone (nanoseconds), and the `Arc` can be iterated safely
for any length of time without (and must not) holding a lock across another lock or call. Lock
order deadlocks thereby disappear structurally; see `region_items`. `import_claims` can no longer
fail: `ui_tracks` / `region_items` are `Arc` snapshot tables, one clone ends the lock hold, and
there is no window where the whole thing is held by another thread (the old implementation
returned `Option` for that reason).

## `DocumentSession::pending_import_for_source`

It is not a relaxation of the security boundary: it only recognises "the path we wrote ourselves
for a host item", and that record was written by the import command **after** the host had built
the item, so the evidence comes from the host.

When the ledger cannot be read it answers "no": this is one side of the **security boundary**,
and a path that cannot be recognised can only be rejected. The ledger is held for microseconds and
the consequence of rejecting is only "this tick the waveform cannot be read"; the frontend already
has "not ready + bounded retry" for `source is not authorized`. Guessing "yes" the other way would
let in a path unrelated to this session.

## `DocumentSession::take_stalled_imports`

No blocking here either: the caller is the 20 ms view timer on the host UI thread. The tick on
which the ledger is held by someone else is skipped; the next `ui_tick` comes again, and
"reporting overdue imports" never needed precision to one particular block.

## `DocumentSession::workspace_view`

The baseline must be of the same generation as the array it describes. Reading in two steps
(fingerprint first, array second) lets the host advance in between and yields a view nobody
recognises. This entry is only for callers that "swap the baseline after patching in place"; the
normal read path goes through `Self::workspace_snapshot`. Lock order: `edits -> timeline ->
baseline -> host facts` (the order the document declares).

## `DocumentSession::compose_root_view_locked`

Why in the same transaction as the view read: `timeline.params_by_root_track` is both the array
the editor sees and part of the `workspace_projection_locked` fingerprint. If geometry changed
(direction / loop / trim / split) and this layer was not rebuilt, the fingerprint decouples from
"what the editor really sees", the common root of "the parameter line stays in the old direction"
and "the commit gate judges a conflict at the wrong time".

Why whole-root replacement and not frame-by-frame merge: the composition input already contains
the baseline layer, with unedited frames being this generation's analysis result. So the output
**is** the full display and there is no need to guess "which frames carry information this round".

(An older doc block about applying the "lock parameter lines" setting to the existing authority was
orphaned in the source; its content: the setting change must move the visible curve position at
once, without a model settle, bake or split; the function returned early by settings generation
(one atomic read; it ran every 33 to 400 ms), and per L5 the generation advances only after the
change **really landed**, otherwise "no live geometry this round" would swallow the switch
forever.)

## `DocumentSession::install_baseline_locked`

The layout key must travel with the curve: the curve and "which layout it belongs to" are an
inseparable pair. Without that line every root on the document timeline would derive as `Stale`
(layout unknown) and the frontend would draw the whole dashed line in the degraded colour although
it is the latest one.

## `DocumentSession::publish_baseline`

Why no notification here: it may run on the ARA model thread, and calling the host re-enters.
Callers notify outside the transaction (see `EditorSession::complete_cached_analysis`). The layout
key takes part in the comparison: when the arrays are identical (for example a clip was only moved
and the content happens to match) a changed key still means "this baseline describes an old
layout" and must be republished. `extra_params` does not take part: it is track settings **carried**
by the baseline, not its identity. The baseline published by the analysis side carries its copy at
that moment, and counting it as "changed" would make one settings change produce a "new baseline"
out of nowhere (downstream would republish the whole parameter view).

## `DocumentSession::baseline_for`

Why purely functional: the inputs are only `timeline` (geometry + track settings) and the content
cache. It must never read `edits` or the display array: that is the entry through which "user
edits get baked into raw values". Why it can run synchronously: `assemble_*_from_cache` only moves
per-clip cached curves into the root array by the current clip windows (memcpy level, no inference);
the cost equals "fetching a parameter array".

Baseline exists but layout changed: do not retry document-side assembly repeatedly. The ARA
document timeline's `source_path` is the persistent id of the ARA source (not a file path), the
content cache is keyed by the real path, so assembly always yields zeros, and retrying every frame
means allocating a full-length array every frame. The right thing is to wait for the analysis side
(which has the real path) to publish a baseline with the new layout key.

Assemble only from readable sources, see `pitch_analysis::cache::source_path_is_readable`: in the render view
`source_path` is the host's source handle and not a file, so assembling the original line from it
only gives a column of zeros. Once that column is marked "ready" the render gate would start the
first render with an empty reference. The criterion is now an explicit predicate (the old
implementation expressed the same thing implicitly through "the cache necessarily misses").

All zeros is not ready: `assemble_pitch_orig_from_cache` also returns a column of zeros when there
are no clips; treating it as ready would defeat the `is_empty` guard of `mixdown` ("looks like a
source curve, actually all zeros" -> silence / pure breath). At least one non-zero sample is needed.

When the content cache is not built yet: keep the previous baseline (**it must be one that is truly
ready**) and mark pending, for the analysis completion to fill in. An unready `stored` must not be
handed back: its `pitch_orig` may only be a placeholder array, and composing with it would take the
placeholder values as the original curve.

## `DocumentSession::baseline_identity_matches`

`refresh_analysis_baseline_for_root` hangs on **every** parameter fetch; it only needs to clone the
whole `TrackParamsState` and publish when "the baseline in the timeline changed" or "the one in the
document is not this one yet". Without the second condition the first frame of a cold restore
would be skipped: the timeline's keys are already right while the document's baseline table is
still empty, so `baseline_is_ready` is false forever. Comparing three keys is enough: the curve is a
pure function of (content key, layout key) (see `pitch_ledger`), and a per-frame comparison is just a
more expensive way of writing the same thing.

## `DocumentSession::workspace_snapshot`

T-D7: a restore failure must not take the display down with it. This used to propagate the
**fatal** restore error with `?`, so a bad archive failed the whole workspace snapshot and the UI
stayed on an empty timeline (the user saw not "parameters not read back" but "nothing at all").
The restored payload and the displayed payload are different things: a failure of the former only
changes readings, the latter must still be produced. Trigger 4, fallback heartbeat: the editor
reads the workspace every 33 to 400 ms; the only cause of a failed merge is "the host graph has not
grown yet", which will pass, and letting this existing heartbeat carry it is simpler than another
timer and does not run idle when the host is still (internal 1 s backoff).

Why `edits` before the timeline: the declared lock order is `transaction -> edits -> timeline ->
host facts` (see `DocumentSession`), while `workspace_timeline_locked` takes `clip_ids` /
`ui_tracks` (host facts) inside. Taking the timeline first would be `host facts -> edits`, an ABBA
with `accept_workspace_edits_with_groups`' `edits -> host facts` (it calls
`parameter_identities_locked` while holding `edits`); the two paths run on the editor actor and the
ARA model thread respectively, a real deadlock candidate. `workspace_timeline_locked` itself does
not touch `edits`, so reversing the order is safe.

Why the view is **not** re-projected here: `workspace_snapshot` is a **read** path that the
editor actor's background refresh can call at any time, and one read must not change the
fingerprint a pending edit depends on (a concurrent apply would judge "workspace changed"). The
view rebuild sits at the two write points where geometry really changed: `remap_and_log` and
`refresh_ui_geometry`.

Why first take only an id set and release the lock at once: `source_failures` and `edit_sources`
were never held together; `media_in_flight_items` has the lock order `regions -> region_items ->
source_failures`, and introducing `edit_sources -> source_failures` here would add a new edge to
the lock-order graph. The id set is small (one per clip), so taking it out first and releasing
saves the lock and avoids a new ABBA candidate.

T-C2: sources are no longer cleared in advance. The old implementation cleared **all** take sources
not in `edit_sources` this round because downstream `materialize_with_byte_limit` fails the whole
snapshot on an unknown id. The cost was that "PCM this round" directly decided "identity this
round": the moment the host revoked sample access (ARA is off by default and switched by the host,
which happens on stop or going to background) every clip turned into a placeholder, and
`last_known` read the just-emptied self and could never come back. Now materialisation **degrades
per clip**: clips lacking PCM merely have no source in this snapshot, the rest are normal; identity
stays on the document side (`media_facts` / ARA mapping) and recovers on the next read of samples.

Same sparse patch as the GUI path, see `workspace::FadeProjection`: only the fades the host
geometry could state this round are in the patch, the rest keep the previously published value
inherited by assembly. This timeline uses **bare ids** (no GUI namespace), so the prefix is empty.

G1: this is the parameter view the editor will **really see**, handed out with its fingerprint. It
is the only baseline for conflict rebasing (see `accept_workspace_edits_with_groups`); it returns
with the snapshot instead of being stored in a table by fingerprint to be looked up at commit time.
A read path does not re-project, but still hands out the root projection of the same generation as
the current array; `adopt` only merges frame by frame and never overwrites a whole root with
defaults. `param_roots` is produced only in `workspace_view` of `refresh_ui_geometry`, so reading
the workspace once does not lock host facts.

## `DocumentSession::validate_workspace_identity`

Why not equality of the whole timeline: position, length, source window, fades and gain are all
host-owned fields, and the host can move or stretch an item while the user draws. Including them in
the criterion would judge a normal concurrent geometry change a conflict (11 times
`Conflict: host geometry changed` within 15 minutes on real hardware). Only a differing identity is
a real conflict, because it means the payload came from another project state.

## `DocumentSession::accept_workspace_edits_with_groups`

Why `_base_edit` is not read: it was meant for an "is the edit generation still the same" check
that was never implemented; what really stops a stale write-back is `base_model` (model generation)
and `previous` (fingerprint of the projection the editor read). The parameter is kept so six call
sites (four in tests) stay untouched, and the underscore writes "it is really not read" into the
signature instead of letting it silently look like an effective guard.

Why geometry generation no longer rejects: the diff domain is **the geometry the editor saw**:
the first argument of `capture` is `client`, which carries the clip window of the moment the user
drew. A host move/stretch of an item meanwhile only affects "where this stroke appears in the
project", which is the **projection's** job and is recomputed with the new geometry by the next
`compose_root_views`. The old implementation rejected hard here, so every time the user moved an
item in the host and drew one stroke back in the plugin they hit `Conflict: host geometry changed`
(11 times in 15 minutes on real hardware). A rebasable concurrent geometry change is not a conflict.

Why the **checked** lock: this is a "read-modify-write and affects the host" path: `candidate` is
derived from `edits` and finally written back to `*edits`. If the previous holder panicked midway
through `merge` / `capture_changes`, `edits` may be left half-written; deriving from it and writing
back would escalate a local panic into project-level edit corruption (which then lands in the host
project through VST3 `getState`). Better to abandon this edit and leave a trace than to modify the
host from a half-written state.

G1: the commit gate changes from "reject" to "rebase". The old implementation rejected the whole
edit whenever "the host moved something while I edited". That conflict is **rebasable**: the user's
intent is "set these frames of this curve to these values", which does not conflict semantically
with "the host moved the item meanwhile", provided the delta lands on **the baseline the editor
saw**.

Why the baseline must be "what the editor read" and not "what is computed now": `capture_changes`
only records the **difference** between `client` and `previous_view`. With the current projection as
baseline, the geometry difference caused by a host move would be taken as "the user edited the
parameters" and written back to the source curve (flattening it); with the editor's own read as the
baseline, segments the user did not touch are **word-for-word identical** on both sides, nothing is
written back, authority (source domain) stays as it was and the geometry change is absorbed by the
projection. The latter is the correct half.

"Rebase or not" needs one comparison, and the baseline is always "what the editor read". The old
implementation kept the baseline in a table indexed by fingerprint, so "rebase or not" and "who is
the baseline" shared one lookup that could miss, and a miss could only guess or reject, both wrong
(guess = write the curve to the wrong frames; reject = drop the user's whole edit). Now the
baseline is delivered with the view and only a reading remains: whether the projection moved decides
only `rebase=yes/no` in the log. The geometry generation is a reading too: a change is no conflict
but "the host moved geometry while drawing" is the scene most needed when chasing misplaced
parameter lines.

Why only identity is validated: position / length / source window / fades are host-owned and the
client just passes them back; requiring them to be word-for-word equal would turn every host
geometry refresh into a commit failure. What must be held is **identity**: the payload may not add
or delete clips or tracks, nor swap a clip for another piece of material.

There is no "per-clip identity" layer any more: its only use was to index curves by clip ownership
(`RegionIdentity`). Authority is indexed by root track and the curve/clip correspondence is decided
by **project time**, so no identity table is needed; `parameter_identities_locked` was deleted with
the atlas.

U-4: the baseline may **only** come from "the one the editor really read". `capture_changes` only
records the difference between `client` and that one. If the baseline is anything else the criterion
becomes "the current view differs from some other view", and "differs" contains the user's edits,
host-move geometry differences and changes of the projection range. Writing that back to the source
curve as user intent is the user-visible "edit a clip and the parameter line resets". The client is
the array the editor submitted this round: `baseline.params` is the **previous** round's view, and
using it as the client would be comparing with itself, giving an always-empty diff, so the user's
strokes never reach authority.

Curves come only from explicit writes: `set_param_frames` is the sole write entry (with a `present`
bitmap), and here only non-curve fields (track settings, groups) are merged. The client's whole
display array is never diffed again: that would solidify geometry differences and unedited originals
as edits.

The display layer's sole writer is the recomposition of authority + baseline + current geometry. The
client array is **not** an input: it is only "what the user sees right now", and differences against
authority are committed explicitly by `set_param_frames`.

The next baseline is produced in this step: `merge_params` copies the client's params verbatim
(host tracks only), so `candidate.params` is the array the editor displays now, and the fingerprint
is of the same generation (computed from the same candidate). The caller must store it back into
`Loaded`; by type it cannot "forget" (the only use of the return value is that).

Once the user's parameter edit lands, the host is told "the persistent state of these modifications
changed". The host saves only what it knows changed; without notification an incremental save would
lose this edit.

## `DocumentSession::plan_render_window`

Why: the memory of materialising a whole span is proportional to the span. If the span fits, render
it whole (byte-for-byte the same as before); if not, render only near the playhead, so the span only
decides "how many segments to render" and no longer "whether rendering is possible". Frames outside
the window are not declared as covered in the snapshot, and playback falls back to the host's
original sound by the existing rule.

Why anchored at the playhead: the user hears the current position; spending limited memory where
they are listening is far more useful than "render one stretch from 0 and never hear what follows".

## `DocumentSession::empty_round_retry`

Why not a fixed 150 ms: an empty round means "the host published an empty model at this instant",
which happens every few hundred milliseconds for the few seconds of dragging a clip. A fixed 150 ms
would turn that period into seven rounds a second of `workspace_view()` plus one input build, none
of which can publish anything; the only visible effect is task objects being born and dying
repeatedly (the status bar "rendering" flashes with them) and the actor being kept busy (unrelated
commands queue). Backoff only changes "how long until the next try", not "will it retry": when
content comes back the next round catches it.

## `DocumentSession::note_empty_round`

Why "report once" and not "every round": empty rounds are normal (every few hundred ms while the
host drags a clip). Reporting each would flood the log and keep the status bar red; never reporting
would leave "really empty" without a voice. The debug line at round 20 (once per empty streak)
answers "why does the status bar flash": a single empty round takes a few milliseconds, but dozens
in a row mean the host keeps publishing an empty model while the actor keeps spawning threads.

## `DocumentSession::apply_workspace_edits_with_progress`

Entry: model not settled means this round never started computing. It must be "superseded" and not
code 17: a conflict means "finished, but the world changed meanwhile and the product is void",
while with the model unsettled we do not even have a usable host graph and the right answer is
"re-layout later". Reporting it as a conflict has downstream effects: the status bar flashes an
error, the replay budget is consumed, and after 8 of them the editor backs off to 5 seconds; the
user sees "the operation does nothing".

The ticket is taken at entry: only changes after this moment are "concurrent"; earlier ones (for
example the stroke the user just finished) are **inputs** to this render, not a conflict.

The authorized track rows are recomputed once per job: the loop builds a render input for **each**
playback instance and they all need the same `tracks`. The old implementation made each instance
rebuild the whole workspace timeline itself in `workspace_timeline_locked()` (including 105
`assigned_scope`s): 52 instances times that cost in one transaction, so a single `accept` held the
transaction for **seconds**. Computed once here, the loop is all cache hits.

The assignment ticket is taken before `ara_render_input` ("same generation as the input"): an
allocation change in between would make the "prepared" version newer than the content and the next
round would take old content as the latest (see `record_prepared`).

When one job renders several owners, progress must be **aggregated per segment**. Each owner's
`render_with_progress` runs 0 to 1. They used to share one callback, which has a "never regress"
criterion (correct: a regression is a pure fault signal to the user), so the second owner's 0 and
then every intermediate value were blocked and the display **stayed at 100%** until the job ended.
After mapping owner `i`'s 0..1 to `[i/n, (i+1)/n)` the whole job is monotonic by construction and
the last owner's 1.0 equals the job's 1.0.

Why no empty snapshot is pushed: an empty snapshot is a **real publish action**: playback then reads
zero sample by sample and the user hears "the processing vanished" once. See `RenderOutcome`.

The exit re-check goes by the ticket only. It answers the one question the job really asks: "does
what I computed still correspond to the version I read"; the ticket already contains `edit / model /
epoch`, more precise than any bool. Why the exit must not ask `model_settled` again: its false value
can come from a temporary event **unrelated** to this job: the host temporarily revoking the PCM
grant for 1.4 seconds mid-job (field case E6), where `revoke_snapshots` pressed the render permission
down. The old implementation read "not ready" here and a finished product was reported as
`Conflict: host model changed` (code 17): the snapshot not published, waveform and sound gone
together. That revoke only advanced `epoch`, and the correct semantics of an `epoch` change is "this
version is void, re-layout once", not "the host model changed, report an error".

Code 17 is narrowed to the real conflict, "the model really changed": only a change of the `model`
component says the host moved the model to a new generation **during** the job, the one failure
where "taking a new baseline does not necessarily converge" and worth the user seeing. Why the log
carries three before/after values: the next field visit can answer "who moved the model" directly:
an edit (`edit` moved), a snapshot voiding (`epoch` moved) or the model itself (`model` moved). The
old reading had a single "not ready" and the three causes looked alike in the log. Everything else
is "superseded by a newer round": re-layout silently, no error.

## `DocumentSession::publish_host_audio`

Why the inventory enumeration cannot do it: the enumeration returns early when "inventory content
did not change", and "regions bound, inventory unchanged" is exactly the field shape of the stall:
the classification was computed once a second and thrown away once a second, so the UI stayed on
"waiting for host audio" forever. This path has no early return; its inputs are all document-level
caches, it touches no host, enumerates no project and changes no other state, at the cost of a few
dozen hash lookups.

Why the folder depth comes from the caller: it is an **instance** fact (on which track this FX
sits) while all other facts are document-level. The GUI hangs on the editor instance, so that copy
is the reading the user should see. The `bound` clamp: the region table and the claim table are
written by different callbacks, and one may have shrunk while the other has not caught up.

## `DocumentSession::replace_region_rows`

Why one function: `region_rows` and `ui_tracks` are the two assembly inputs, and the assembler uses
their **generation pair** to judge "did the two inputs read this round move compared with the last
attempt". The region-table writer used to advance only the generation and did **not** register
"assembly inputs changed", so the shape "region table changed while the inventory did not" (moving
or splitting an item in the host: regions rebuilt, item geometry unchanged) never triggered
re-assembly. Those clips stayed placeholders without `source_path`, placeholders counted as
"waiting for audio", and that in turn lifted the host-audio reading back to "waiting": a
self-locking loop that the UI alone cannot tell from "the host has not given it yet".

Why the generation advances only here: the generation and "mark dirty" must be two consequences of
one write; split into two places one of them is bound to be forgotten, and the forgotten case
raises no error, it just leaves clips without a source permanently.

## `DocumentSession::note_instance_storm`

Why this line: REAPER builds one instance per playback region (52 in the reference project), so one
load produced 2 271 lines of per-instance lifecycle logs while they answer a single question:
**how many were built and how long it took**. Merged into one line, what really deserves a look
during the storm (which link has not finished) shows up.

Why wait for 1 s of stability: the instance count grows monotonically during a storm and no single
growth is a conclusion. Only when it has stopped for a second does "built N this time, took M ms"
hold. The baseline is the last stable number (after reporting `count` no longer changes), not the
last observed number. The start must be the first create callback: the next observation already
sees 109, and taking "observed change" as the start would record an 8.6 s build as 0 ms. The
duration is measured to the arrival of the **last instance**; measuring to the end of the stable
window would add 1 s to every wave, and 1 s is just the most meaningful step between the two
numbers (49 vs 52 instances differ by 3 but the duration by 2.3x).

## `DocumentSession::note_binding_solve`

Only successes are recorded: a failure (grant revoked midway, host project changing) is not
"mismatch"; it does not even support a conclusion. Recording failures would write the normal jitter
of the loading window as a geometry mismatch.

## `DocumentSession::snapshot_edit_state`

Why `try_lock`: both call sites may already be inside a command holding the edit authority: opening
a block (`begin_request`) and closing it (the drop of `UndoRequestGuard`) both happen at the tail of
a command function. `std::sync::Mutex` is not reentrant, so blocking in place is a self-deadlock,
whose field shape is "the process freezes quietly and the log has not one word". On failure the
caller records a pending "re-snapshot" that the host tick completes in a context **holding no
lock**. Better one tick late than freezing the host.

## `DocumentSession::note_undo_block_open`

Why grab at the open moment: when the block closes the authority is already the state **after** the
edit, while "undoing the first stroke" must return to the one before it; only this moment can still
get it. When unavailable it counts as no baseline yet and is grabbed at the next open: failure only
makes "undo the first stroke" unavailable and never gives a wrong state.

## `DocumentSession::service_param_history`

Why the two things share one tick: both read only the host cursor, readable only on the host
thread; two paths would each read once, and "the entry just recorded is immediately taken as a
replay by itself" could occur.

The cursor reading became edge-triggered: it is the only direct reading of "where the host undo
stack stands now", and this function is called by the heartbeat of each of 105 instances (about
50 Hz). The old reading was keyed on `(entry, state, depth)` and printed only at **recording**, so
the shape "cursor moved but nothing recorded" (exactly the replay of an entry we did not know) was
invisible in the log. All instances read the **same document's** same cursor, so one process-wide
key does not flap (flapping only happens for readings where each instance has its own value, see
the 3113 lines of `ara.render.version`).

Recording uses the cursor of the **block-close moment** (`recorded`): the tick's `cursor` may
already be the position after the user's later Ctrl+Z, and recording with it would log the undo as
a new entry. The Info line is unlimited: at most one per user undo and the positive reading of "the
curve came back"; the label names the undone step (its name on the host undo stack).

## `DocumentSession::apply_undo_snapshot`

Why reuse `merge_restore_locked`: it already handles revision monotonicity, dedup, scope narrowing
and "the display must be recomposed after a restore". Undo and archive merge are two sources of the
same thing; writing an implementation each would drift, and the cost of drift is exactly "the curve
jumps twice after an undo". Why `arrived_in_host_replay` is true: this snapshot is the payload of a
host replay and must **overwrite** the online authority (including "absent in payload means
delete"), not only fill gaps.

## `DocumentSession::reconcile_parameter_geometry`

Why a **partial** frame: `workspace_timeline_locked` here is already filtered by this instance's
assignment; treating it as a full frame would let "clips not assigned this round" vanish from the
log. The settle path (`remap_and_log`) provides the full frame.

## `DocumentSession::private_group_descendants`

Why the write path must expand: a group shares one parameter line (user manual: "a track group
shares one set of parameters, child tracks inherit from the root track"). The GUI gives only the
group root one line, so when the user draws on it `set_param_frames` reports the **root's** id.
Rendering and archiving, however, fetch parameters per **physical track**:
`workspace_timeline_locked` carries no private group edges (groups exist only in the GUID tree of
`edits.groups`). If the child tracks' authority does not follow the write, the user sees "drew it,
only the root track sounds, the children do nothing".

Why only for group roots: a child's own offset parameters (cents / degree / formant) write the
child itself and there are no descendants on that path; `root` is resolved on the host physical
graph, so a child always resolves to itself.

Why a visited set: the group tree is dragged out by the user and a bad archive may contain a cycle.
Better to write one track fewer than to let one stroke spin the command thread to death.

## `DocumentSession::read_authority_frames`

The read time is logged because this path is driven by every zoom and scroll of the GUI, and it
once contained an O(project frames x edit runs) display composition (see `run_frame_window`). After
that was fixed the number must still answer "is the next one slow again", so there is a reading
rate-limited per call site instead of recounting from memory when something goes wrong. The
tri-state derives once and logs on change only because it is read 50 times a second; it answers
"why is the dashed line drawn this way", which was the one question the previous round could not
answer from the log (the frontend drew no line at all while the log said "published").

`param.mutate` is the only curve-change reading in `write_authority_range`: `cause` names who changed
it (user write, undo restore, geometry transaction), which previously looked identical in the log so
"the parameter line changed by itself" could not be attributed. `runs=A->B` gives the run-count change
of the root and is the only cheap criterion for internal errors such as "an extra overlapping run".

## `DocumentSession::MAX_RESTORE_FRAMES`

Why not `project_sec`: runs live in project time, independent of clips; the user may draw a line
after the last clip (the write path always allowed it), so they must be able to erase it. The old
implementation clamped the interval to `target_param_frames` (= the end of the last clip), so a
reset "outside the clips" always had `count == 0`: it returned `ok:true` and changed nothing, and
the frontend's next fetch brought the line back (the user-reported "spring back"). Now the only
bound is "frames processed per request", the same order as `MAX_RUN_VALUES` of `write_range`;
larger only walks existing runs and allocates no memory. Resetting a group root resets the whole
group for the same reason as writing: the right-click "reset" acts on the one line the group
shares, and child tracks must return to baseline with it. Display must be of the same generation as
authority: the old implementation only advanced `revision` and display waited for the next
`workspace_view()`, while the snapshot right after a right-click reset may come from another path
(render, diagnostics) and the user saw "let go and it comes back".

## `DocumentSession::geometry_key_for`

Why not `clip.id` directly: it migrates between `ara-region-{key}` and `ara-item-{guid}`; keyed by
id, a migration makes the journal "lose one, gain one" and the next move cannot compute a Move (the
user sees "lock on behaves like lock off").

## `DocumentSession::reconcile_parameter_geometry_locked`

Why `GeometryFrame` and not a bare array: `complete` is the only criterion for pruning. The old
signature (`&[ClipGeometry]`) made "empty frame" look the same as "all deleted", so any filtering by
the presentation layer would clear the journal.

Diagnostics: geometry is the first scene of "lock not effective" reports; the reading answers "how
many clips in this frame, how many in the journal, which deltas were computed". Without it a "the
lock did not take effect" report can only be reversed out of the code (see
`docs/superpowers/plans/...-round2.md` section 1.5). Each delta carries two windows because
"classified as a stretch" is not the answer; the answer is "which fact made it so". Geometry
classification looks at only three host facts (project window, source window, playback rate), and
all three used to live only in memory, so "splitting an item squeezes the parameter line into half"
could only be found by reasoning from code (a looped source's source window does not shrink with
length, so the computed rate doubles and impersonates a stretch). With both windows in the same
line the next field log can point at it directly.

Derived display is recomposed by the caller on its own timeline: `materialize_views_locked` replaces
`edits.params` wholesale, while the `timeline` obtained here may be another host view, and
overwriting with it would write host-new root ids into online authority, so the next reconcile
would judge the track "unrecognised".

Why geometry transactions also go through `param.mutate`: they had **no reading at all**. A curve
was moved while the log had only one `[geom] ... deltas=[...]` line (the classifier's input, not
"authority really changed"). So the opposite reports "lock on but line did not move" and "lock off
but line moved" looked identical in the log, both with only the geom line. Sharing the user-drawing
key makes "when and by whom was this curve changed" one stream.

## `DocumentSession::encode_partial`

Why: a whole archive rewrites all state even when only one modification changed, while the filter of
`storeObjectsToArchive` exists to store by object granularity (`ARAInterface.h:2979-2988`). Without
it the host gets `kARAFalse` and **loses** the edit when it saves incrementally.

Why clone the whole state and then trim: starting from `EditState::default()` drops **all** state,
including the parameters of the very modifications to be saved; trimming must be "pick the selected
part from the complete state", not "fill from empty".

Trimming criterion, per root track: authority is root-scoped while ARA's "selected part" is selected
by modification. There is no direct edge between the two, so step back: as long as a root track this
instance serves still has regions of a selected modification, keep all curves of that root. Better
to carry one track's curves too many than trim user data by a guessed edge.

## `DocumentSession::merge_partial_restores`

Merge and not replace: a partial payload only carries the part that was selected; replacing would
clear the unselected state (other modifications' parameters, the document-level parameter table).

## `DocumentSession::set_graph_ledger`

Why on the document and not passed around: diagnostic paths (`stuck_report` / evidence bundle)
only need "how far this document's graph got"; recording it here spares every caller holding the
bridge type. It is idempotent: the host takes it over once per controller built; on rebind a new
ledger is swapped in and old readings expire, which is what we want (a new document starts its
books from zero).

## `DocumentSession::note_project_dirty`

Why moved from the block-close path to here: the old implementation sent one `setDirty` to each of
the 105 links before `Undo_EndBlock2`, which is 41 to 105 COM calls per gesture, right next to
`Undo_EndBlock2`; and the host did not come to fetch our state because of it (`getState` 0 times).
What it bought was only "the project is dirty", which is enough to declare once **after
publishing**. The real flush is still on the 20 ms heartbeat (`EditorLink::flush_dirty`): this
function only sets the flag. Sending fewer `setDirty` calls does not make the project look clean
(`Undo_BeginBlock2` / `EndBlock2` themselves mark it dirty), it just no longer pays 105 extra calls.

## `DocumentSession::mark_host_dirty`

A document-level fact rather than a view-level one: the host decides at `Undo_EndBlock2` whether to
write this plugin's component state into the undo point, and the criterion is whether we declared
dirty; the block closes on the **receipt thread**, which has no "view" concept. The mark must
therefore land on "all links of the document", the same table as the list flushed at block close
(`routing::flush_all_dirty`). The count is returned so the block-close reading says on how many
links the mark landed; otherwise the next field visit could only see "no state of ours in the undo
point".

## `DocumentSession::mark_model_unsettled`

Why this is a third writer and legitimate: the other two writers say "settle done" and "content
changed", this one says "the model never grew". It happens in the mapping-failure branch of
`end_editing`, and is called only when **no timeline was ever published**: nothing is renderable
then, and the answer to "can we re-layout and publish" really is no. Forcing it into
`clear_renderers_locked` would also advance `revision` / `render_epoch` and broadcast "the host just
changed content", disguising a failed mapping as a normal content change.

Why not `store(false)` in place: the writers of `model_settled` must be enumerable, a fourth
in-place write would be a fourth definition of "what counts as settled".
`scripts/checks/check-ready-writers.py` therefore knows exactly these three names.

## `DocumentSession::register`

Why sweep here: the region identity table is **process-wide**, and a previous document may not have
completed `destroy_document` (hosts do not destroy leaf-first) and left ownerless keys. A new
document sweeps registrations "whose owning document is dead" at registration so that "reopen the
project" does not depend on later creation order to shed the previous remains; otherwise
`create_playback_region` collides on the same addresses, the host never delivers a region again
and the UI stays on "waiting for host audio" forever. Why ask each for liveness: several documents
can coexist in one process (multiple project windows); only dead documents' registrations are
cleared, never the whole table.

## `DocumentSession::close`

Why the clip ids are taken before clearing: the formant generation table in the kernel is
**process-wide** and several projects (ARA documents) can be open at once. Clearing it whole would
erase the active generations of another project still being edited; its background rebuild would
then think its generation expired and give up silently ("waveforms / formants stop updating in the
other project"). The table (`FORMANT_REBUILD_GENERATIONS`) is indexed by clip id and only grows:
entries are overwritten only when the same clip is rebuilt, and after a project switch the old clip
ids never reappear; its cleanup function used to have **no callers**. One entry is small but
repeated project imports keep it growing. Only this document's ids are cleared.

The interleaved views are released with the document: they are copies at the "whole source" scale,
and waiting for the `Arc` count to reach zero would charge hundreds of MB of explicit quota on the
process budget although the document no longer renders. The undo journal is dropped with it: each
entry holds a document-level authority, and waiting for `Arc` to reach zero would pin the whole
project's history in process memory.

Grant / fact maps are released with the document: `region_items` / `authorized_takes` /
`authorized_sources` / `split_media_from` used to be cleared only at document destruction while
region destroy callbacks do not reclaim them, so in a long session every split / move / paste left
an entry that was never freed.

## `DocumentSession::detach_owner`

The host reuses the same processor and migrates an instance from an old document to a new one; the
old document may still be alive. Only **this** owner's lease must be detached, never the whole
document nor other instances in the same document (multi-project windows / multiple instances).

## `DocumentSession::prepare_renderers`

T2: `ready` is narrowed to "the model settled" and no longer pretends "input usable". It used to
carry two things: "we ran one settle" and "the host delivered usable input". The latter cannot be
judged at all (the host can grant 0 sources and everything "succeeds"), so after reopening a project
the UI showed "waiting for host audio" with nothing abnormal in the log. Why **not** clear it by
`input_verdict` here: that would turn "the host has not given audio" into "render permission
revoked", and `ara_render_input` would fail once in every normal loading window, whose downstream
is "the snapshot stays at the previous version", harder to diagnose than silence. The verdict's real
consumer is **presentation**: `ensure_loaded` distinguishes "waiting for audio" from "real
conflict", and `decorate_host_audio` gives actionable classification.

WP-6: no longer leaving empty-handed; leave a pending marker for the 20 ms tick to retry and count
the skip in the ledger of causes of `[render] deferred model-not-settled`.

The ARA archive's landing point is the **document**, not some owner. The payload is **document-level**
(`storeDocumentToArchive` is a document controller callback), while the merge criterion used to be
**per instance** (only the regions assigned to this instance). As soon as two tracks of a project had
parameter edits, "the track not belonging to this instance" reconciled to Unobserved, the payload
stayed pending forever, and the I3 guard then kept all later new edits from reaching disk; the
user's words were "edited it in vain". Now there is one merge entry, `merge_archive_restore_locked`
(the candidate set is the whole `track_bindings`). Partial archives merge first (by key, never
overwriting the whole state), then the whole one. It is `_locked` because this function holds
`transaction` and the public entry takes the same non-reentrant lock, an instant self-deadlock (the
reported "host unresponsive after reopening an ARA project").

The per-owner loop must be rate-limited: `owners` is **all** instances (one per region in REAPER,
53 measured) and the settle comes with every edit; a systemic problem would print dozens of lines at
once and wash away the one unique line. The key is shared with the two other call sites.

The fan-out became O(1): only advance the generation and do not work for the instances. The old
implementation did `for owner in owners { owner.refresh_host_state_for_model() }` here, and that
method makes real host calls (`resolve_placement`, `geometry_revision` x2,
`geometry`/`geometries`, `ui_scope`). The caller is `end_editing`, so **one instance's
`endEditing` solved geometry for all 105 instances**. Field reading: in 3.2 seconds 52 pairs of
callbacks of about 55 ms each, in total about 27 000 host calls, all inside `Undo_DoUndo2`, in the
window where the host message pump was stalled (the user saw "REAPER not responding"). Now there are
only N atomic writes; each instance refreshes its own copy on its own `hfs-render-prepare` worker,
deduplicated by generation (see `ExtensionOwner::refresh_if_generation_changed`). One instance's
geometry only concerns its own regions, so it was never another's job to compute it.

It must **never** wait here: the main callers are ARA `end_editing` (the tail of `remap_and_log`)
and the archive callbacks, both on the host thread and both entered **synchronously** by the host.
Waiting for the first snapshot would hold the host message pump here, and REAPER was judged
`AppHangB1` (`reaper.exe stopped interacting with Windows`) on site. The notification itself does not
wait either.

## `DocumentSession::note_archive_unmerged`

A count and not only a log line: it is the only direct evidence of "edits cannot reach disk". The
user report "edited it in vain" is exactly this happening repeatedly; a cumulative number lets
"occasional" and "always" be told apart in the diagnostics bundle.

## `DocumentSession::archive_already_merged` (merge idempotence)

The criterion is "digest + watermark": the digest answers "is it the same user data", the watermark
answers "did anyone change the online authority after the merge". When both hold, merging again
gives the same result, because the merge is idempotent for itself (roots inside the scope are
replaced whole by the payload, roots outside it are untouched, display is recomputed by
composition). See `last_merged`.

## `DocumentSession::payload_already_merged`

Why the second criterion is a watermark and not a digest: using "the digest of the online state"
would require the **root sets** of the two states to be identical, while component state is trimmed
per instance: after the first instance merged root A the online state is {A}; when the second
instance arrives with a payload of root B the two digests should differ (it really has to merge).
Conversely, replaying the payload of root A on {A,B} also differs, so the dedup would never take
effect. The watermark only asks "did anyone touch it", independent of the root set.

`note_payload_merged` reads the revision **after** the merge because the merge itself advances it
(`merge` returns `base_revision + 1`); if it is unchanged at the next comparison, nobody touched
the authority meanwhile.

## `DocumentSession::merge_restore_locked`

Why on the document and not on some instance: `storeDocumentToArchive` is a **document controller**
callback and the payload covers the whole document, while the merge criterion used to be
**per instance** (only the regions assigned to this instance). As soon as two tracks of the project
had parameter edits, "the track not belonging to this instance" reconciled to Unobserved, the payload
stayed pending forever, and the guard "no overwriting the archive while an unmerged payload exists"
then kept **all later new edits from reaching disk**. That is the mechanism of "edited it in vain".
Why the candidate set is the whole `track_bindings`: it is written from real sequence edges and is
a **document-level** ownership fact; narrowing it by an instance's assignment is the semantics of
VST3 component state, not of an archive.

T18: an identity mismatch is "still waiting", not "failed". The contract of `reconcile` is strict:
any old track without a unique identity in the new graph is `Err` (guessing ownership would attach
parameters to someone else's track). But a mismatch has two causes with opposite handling: a broken
archive means a real failure, while a host graph not yet grown **this time** means keep waiting.

Third round: restore no longer goes through the atlas. Parameter edits have one representation
(`authority`) and display is composed uniformly by `compose_param_view_with` after the merge. The
old implementation had three atlas segments here (migrate gaps / derive authority from the atlas /
capture again), which were the source of "after restore some edits are invisible": atlas and
authority each told a story and display only recognised one. The baseline cache in the archive is
not edit truth but the source of the "original values" of the first cold-restore render. Without
reinstalling it into the document baseline on merge, the compose below could only see an empty host
timeline, the generated display arrays would lack `pitch_orig`, and the renderer would take the user
curve as "no source F0" and pass the original sound through. Only roots the document does not have
are filled: an online analysis baseline already published always wins. The layout key must be seeded
too: without it `baseline_needs_rebuild` is always true and `baseline_for` retries a rebuild from the
(still cold) content cache every frame and then falls back, treating this archive baseline as
"stale"; the audibility of the first cold-restore frame depends on this baseline entirely and it
must not be stuck in a "recompute every time" state.

The client is the restored timeline: `merge` takes track/clip settings and the display cache from
it, and the curve truth is in the `authority` merge below.

G5: the authority-side merge has two kinds and must not always overwrite:

- online state empty (cold start): install the whole payload, there is no other data source;
- the payload arrived while we were inside an edit session (undo/redo): overwrite, undo must take
  effect;
- everything else (the host handing back an old payload): fill by key, only keys the online state
  lacks.

G5-2: a replay is authoritative too. `arrived_in_host_replay` is judged on arrival by
`restore_state` (host undo cursor moved back / payload differs from online state). Without it,
REAPER's native Ctrl+Z would fall into the "fill only" branch: the roots in the payload already exist
online, so they would be skipped entirely and the line the user drew would not move, as if the undo
never happened. Direction reading: undo moves the authority **back** and redo **forward**, both must
overwrite, so direction is only recorded and not a criterion. An older plan wanted a hard assertion
"after overwriting the revision must be smaller", which would veto redo (the redo payload is newer
than the online state after the undo). The real criteria are "the host moved the cursor back" or
"this payload differs from online", both judged in `restore_state`.

The single authority merge: cold start / undo / replay overwrite; the rest only fill roots absent
online. Why the overwrite is a "whole replacement inside the scope" and not per-root insertion: in
the target state of "undo the first stroke on this root track" that root does not exist at all;
per-root insertion can only add and never subtract, so after the undo the curve would stay as it
was, the same kind of error as "the undo never happened". Why the replacement must be **narrowed to
the payload's scope**: component state is **trimmed per instance**: in a 52-item project each
playback instance writes only its own few roots (see the assignment narrowing of `capture_edits`
and `merge_pending_restore` filtering `bindings` to this instance's assignment). Interpreting "the
payload decides" as "replace everything" would let the second instance's payload erase the first
instance's roots wholesale, showing as "after pasting only the last instance's curves remain". So
the scope is **declared by the caller**: `bindings` is "which tracks this payload is responsible
for". A document archive passes the whole `track_bindings` (so it still replaces whole), component
state passes this instance's assignment. Roots inside the scope are decided by the payload
(including "absent in payload means delete", which is what undoing back to empty relies on); roots
outside the scope are untouchable. Roots the payload itself mentions are also folded into the scope:
`unbound` entries are not in `bindings` but are really this payload's data, and keeping old
authority would let two data sets take turns writing the same slot.

Why only roots **in scope** are recomposed: composition is one full-length array allocation and
fill, O(project frames) (a 96-second track at 10 ms frames is about 9600 f32). Roots outside the
scope had neither authority nor baseline touched by this merge, so recomposition would only give a
**byte-identical** array, and per-instance fan-out makes that 52 wasted arrays (the field log has 93
`[param] host replay` lines, each backed by a full-root composition). The `[param] host replay
applied` reading shows how much the replay moved: `scope` is the range the payload declared and
`recomposed` the number of roots really recomposed; equal means the narrowing took effect, and
`scope` far below the project's root count means the payload was only responsible for a few tracks
(component state is trimmed per instance, which is normal). Without the line, "52 instances each
merging once" and "1 instance merging once" differ only in line count in the log.

## `DocumentSession::archive_merge_stamp`

Why these three: the whole input of `reconcile` is "archive + binding graph + host timeline"; the
archive does not move while pending, so **only the latter two can flip the criterion**. Hashing them
(with member detail) into one number answers "is the reason for the last failure still there". Why
member detail and not only the length: `pick_binding` matches (modification, source) pairs; when a
region swaps its source the length stays and the content changes, which is exactly the shape of
"the graph has grown".

## `DocumentSession::merge_archive_restore`

Why it takes its own transaction: it has four trigger points (archive arrival / instance binding /
inventory advance / model settle) and two of them are outside the document transaction; taking it
here spares call sites from remembering that. The backoff exists because it is retried on workspace
snapshots (33 to 400 ms): without it an O(curves) rebind would run every frame during the few seconds
when "the host graph has not grown". Changed inputs skip the backoff: its reason is "the host graph
has not grown yet", which is a **state**; once it moves the reason for the last failure is gone and
waiting out a whole second only keeps the user's edits absent for longer. It re-projects once after
the merge: a merge means "authority just changed" while view rebuilds only happen when "the geometry
generation changed"; without this step the first frame after reopening a project would show no
curves. It shares the watermark with the component-state channel: the component state the host often
re-delivers right after a restore must not merge again.

## `DocumentSession::has_unmerged_restore`

Why the archive path asks it: the only correct answer of `store_document` is "give back the one the
host gave us". While a payload is pending, the in-memory `edits` are **not** the user's data;
re-encoding them over `archive_cache` would replace the user's parameters with defaults on disk, and
every later host save would solidify the result.

## `DocumentSession::report_playback_ownership`

Why pushed and not left for each instance to query: `is_editor_only()` is evaluated on the **audio
thread** (`vst3.rs::audio_process`) and can read only one atomic of this instance, while "does the
document still have another playback instance" is a document-level fact. It is computed once at each
binding / assignment change and pushed over; the change frequency is "the user adds or removes plugin
instances", not the audio frame rate.

Why this no longer breaks the pass-through contract: it used to compare only "is this instance an
editor", and REAPER's normal editor instance and "Cubase did not assign playback" are really the same
shape at the **instance level**. Comparing the **document-level** fact tells them apart: REAPER's
editor instance has playback siblings, so it still passes through; Cubase's single instance has no
playback sibling, so it takes over rendering (field log: `playback ownership: 1 live renderer
instance(s) but NONE holds the playback role`, the user-reported "editing does not change the
sound").

Why promotion is necessary: `set_playback_covered(false)` makes the editor instance's
`is_editor_only()` true, so it switches from "pass the host sound through" to the snapshot path; and
it may well never have `prepare()`d (`prepare()` returns at once when `!renders_playback()`), so the
snapshot is empty and every audio block is pure zero. Conversely, if the playback instance closes
first and the editor instance is not promoted, nobody sounds either. Both sides point to the same
action: pick an instance that can sound. Why it requires "already prepared": an instance that was
never prepared has no snapshot to publish, and promoting it only widens silence from one instance
to another. When none can be picked keep `covered = false` so that all instances pass the host sound
through, at least not silence.

Only promote an instance that already has a prepared snapshot, never the first one. The old
implementation fell back to `owners.first()` when no instance had prepared a snapshot: the editor
instance was promoted to renderer with an empty snapshot, so every audio block was pure zero. The
field case (REAPER, 2026-12-01 01:39:59) had exactly this shape: `writer 1 takes over rendering: no
instance ... holds the playback role (roles=0x6)`, followed by 40 seconds of `snapshot readout:
misses=3074`, and the user heard "no sound for the first 40 seconds". With nothing promotable keep
`covered = false`: all instances pass the host sound through. When a real playback instance appears
(REAPER only gave one at 01:40:39) or some instance completes a prepare, this path runs again and
promotes correctly. Nobody can sound: do **not** take over rendering. Letting the editor instance take
over only replaces "the host sound" with "a string of zeros" (its `prepare()` returns at once when
`!renders_playback()` so the snapshot stays empty forever). The trade-off is explicit: **passing the
host sound through** (the user at least hears the material) beats **publishing zeros** (sounds like
the plugin is broken).

## `DocumentSession::renderer_diagnostics`

The diagnostics bundle can be exported at any moment and per-output range readings need the
current assignment range; it is not worth triggering a full snapshot for it. It gives "busy or not,
errors or not, which version was prepared", which covers exactly the two reports "render result is
stale" and "never got prepared". Reading age: `Unknown` (the host offers no such API family, any
non-REAPER host) differs from "not sampled for long" (no sampling opportunity found); a report can
separate them (the most common cause of "bypassed but still rendering" is this one staying `None`).
The age of the definite reading, with `None` meaning never read, together with it separates "never
sampled" (both None) from "sampled but not read" (value above, None here). The placement
(`track-fx` / `take-fx` / `unbound`) determines which chain the bypass is read from, which inventory
span is enumerated and which capability bits are off; "bypassed but still rendering" first needs
this ruled out as a misplaced reading. The document-level gate equals
`combine(renderers[].host_bypass_vote)`: with both arrays together one sees at a glance "why the gate
did not close": nobody voted, or someone voted `active`. For the assembly inputs see
`assembly_consumed`: when out of sync `unbound` is deferred by one round first, and this pair of
numbers is the answer to "who has not caught up".

## `DocumentSession::note_content_change`

Why one shared helper: `ready` has three false-setting points (`close` / `clear_renderers` /
`revoke_snapshots`), and `ensure_loaded` uses this time to separate "the host is converging" from
"the host never converges" (see the field). Missing any one reports that class of change as a
user-level conflict, which is exactly the `Conflict: host changed` that still appeared after
reopening a project: the host's PCM grant goes through `refresh_source_pcm` -> `revoke_renderers()`
-> `revoke_snapshots()`, which had **not** recorded this time.

## `DocumentSession::note_model_callback`

Why counted on the document: the coalescing rate is a **document-level** conclusion: 105 instances
each called back once equals one instance called back 105 times for "how many times will this
round's document-level settle run". Counting on the instance would give "how many times this
instance was called", which is not the question.

## `DocumentSession::service_render_retries`

Why retries need a **document-level** tick: retries cannot depend on host callbacks: a still project
sends none, and "model not settled / inventory late / version in flight" is exactly what needs another
go. The view timer (20 ms) is the only tick that always runs, driven by the **leader** instance
(see `refresh_host_transport_tick`). Cost: one atomic read per instance; no host call, no lock, no
allocation, no formatting; this tick runs every 20 ms in steady state, so any extra cost is multiplied
by 50.

## `DocumentSession::workspace_tracks`, `refresh_workspace_tracks_locked`

Why `Option` and not recomputing itself: recomputing needs `workspace_timeline_locked`, which needs
`document.transaction`; the caller (`ara_render_input`) is inside that transaction but **cannot**
take the lock again here (`Mutex` is not reentrant). So "none" is left to the caller to take its
original path: slow but correct.

Why the old value is kept on failure: `workspace_timeline_locked` returns `Err` in the window "the
timeline is not published yet". Clearing the cache at that moment would degrade the next read to
rebuilding the whole workspace, the costliest round of the loading window; keeping the old value at
most makes the track rows one tick late, a far smaller cost than a rebuild. Take the stamp before
computing: the reverse (compute, then take) records a change during the computation as "already
reflected" and loses that change permanently; taking first costs at most one extra compute.

## `DocumentSession::publish_generation`

Invariant I-12: a document-level event costs a single instance one atomic write. Nothing else is
done on purpose: no geometry solving, no inventory enumeration, no host access, no string
formatting. Whoever needs the new generation fetches it on their own thread after deduplicating by
generation; see `ExtensionOwner::refresh_if_generation_changed`. Why still iterate the instances:
"each instance has an atomic of its own" itself dictates N writes; but N atomic writes are nanosecond
level, four orders of magnitude from N host calls (tens of microseconds to milliseconds each). That
boundary is all of section 3.5 of the plan.

## `DocumentSession::request_settle_if_overdue`

T23: it gives the three "host stops calling back" dead ends a plugin-side exit.

Why it must exist: `ready` returns to true through only four entries: `endEditing`,
`notifyModelUpdates` (-> flush), `refresh_source_pcm` (requires `!editing`) and the ARA archive
restore. **All four are in the host's hands.** Once the host `beginEditing`s and never closes, or
accumulates model changes and no longer calls `notifyModelUpdates`, the plugin stays not-ready
forever; the user's only way out is to delete the plugin and add it again. That is not "some bug",
it is **no exit**.

Why "set a request" and not close directly: the bridge's `PluginRuntime` is owned exclusively by the
document controller and is not `Send`/`Sync`, so calling it straight from the view timer is undefined
behaviour. Only two atomics are set here, consumed by the controller at the entry of the **next
callback of any kind** (`runtime_mut` and `notifyModelUpdates`).

Why repeated calls are fine: pure atomic read plus idempotent set, callable on the audio thread.
Boundary: when the host stops sending callbacks altogether this can only wait for the next one; the
fallback for that stretch is the VST3 side's `getState` / `setActive` (host save and activation), and
this function does not pretend to cover it.

## `DocumentSession::stuck_report`

T6: why it must exist: the real reason these four classes of symptoms recur is not some bug but that
**failures cannot be attributed**: a dozen paths can exit silently early and the scenes they leave
look almost the same. This line turns each early exit into a named number so the next round need not
reverse-engineer from bitmasks and call order. T11: the graph ledger joins this line; without it
"the host sent no graph" and "we rejected the graph" look identical here, and that is the shape
common to the recurring symptoms: two paths sharing one reading.

## `DocumentSession::diag_line`

Why this line must exist: in 19 rounds of investigation not one real-machine log was obtained: the
user did not know where to find it, and no reading in the log answered "which link broke". The whole
chain is regions -> items -> authorized -> pcm -> clips_src, and every link can be answered with one
integer, so "after reopening a project all clips wait for audio" no longer needs guessing:

- items=0 with regions>0: host geometry / inventory is not connected (the native extension link);
- authorized=0 with items>0: the grant table was not written (the writer of `authorized_takes` did not
  run);
- authorized>0 with pcm=0: the PCM was not read (the source layer);
- pcm>0 with clips_src=0: the **identity chain is broken** (media identity was not attached to the
  clip).

Why only these fields: they are all **counts** that do not vary with host model or project content,
so two runs can be compared directly.

`dupes` is a **presentation-layer** reading: how many duplicate clips the last
`present_host_inventory` collapsed. The render timeline only ever holds one, so the number was
completely unobservable, while "the same item drawn as two clips" is exactly the user-reported
symptom. `dirty` reads the "notify, do not wait" discipline: "document-level change only notifies and
never waits" means after a change a batch of instances is marked dirty, each computes asynchronously
and clears the bit; in steady state the number should return to zero, and permanently non-zero means
"notified but nobody computes" (the prepare queue is dead / the version gate never matches). The
interleaved-view reading: one interleaved copy per source (no longer counted in `required`); the two
numbers answer "how many bytes the cache is really holding" and are direct evidence of who eats the
budget. The admission reading: `active/ceiling` answers "how many whole-span syntheses run at once";
in a chain whose concurrency the host decides, it is the only bound decided by **us**.

Why a histogram and not "the first dirty instance's reason": 53 instances can have 53 reasons.
Reporting only the first hides the most important question: "is it the **same** reason marking all
instances dirty every tick" and "each instance was called once" are completely different things that
look identical in a single reading. Counting by reason makes the former visible at a glance
(`render-epoch:52`). Why names and not codes: the field line `dirty_reason=1` was a bare number and the
reader had to look in the source to learn it was `assignment`; see
`RenderDirtyReason::name_of_code`.

## `DocumentSession::log_diag_if_changed`

Why dedup: it runs at every settle (once per host edit); without dedup the log becomes a constant
repeated line, which is the reason "nobody can stand reading it". Why also a time gate: with
change-only dedup a steady-state project has **not one diag line** in a whole session, exactly when it
is needed ("why did it render again" happens in the steady state). With time-only printing an edit
storm would flood with the same line. Taking the union: print at once on change, otherwise every 10 s.

## `DocumentSession::backdate_settle`

Why: in real life "the host stuck for 30 seconds" cannot be waited for in a unit test; backdating the
start is equivalent and introduces no `sleep` (which would make the suite slow and unstable).

## `DocumentSession::note_structure_change`

Why this is the only thing the per-item callbacks may do: `endEditing`, `bindDocumentToExtension` and
the region-allocation callbacks are all **per item / per instance** (REAPER has one instance per
playback region, 105 groups measured in one delete storm). Letting each do one round of document-level
work costs `O(instances x document size)`, 3 to 6 seconds of host-thread occupation within 5 seconds
on site. Why it takes no lock: it is called synchronously on the host main thread while the settle
takes `transaction` and the host inventory; waiting for a lock here would move "the host stalls" from
the settle to the registration. Three atomic adds plus two atomic writes, callable from any thread at
any time.

## `DocumentSession::note_content_invalidation`

Why ARA region callbacks must use this path: they arrive one by one on the host main thread, and
pasting 52 items is 52 `create_playback_region` calls. Doing `clear_renderers()` every time equals 52
global invalidations plus 52 `revision` advances, while an in-flight host enumeration is **bound** to
be cancelled midway and back off to 2 s; what it cancels is exactly the inventory "where should the
new item bind", so convergence is pushed back by ten-odd seconds.

## `DocumentSession::clear_renderers`

The name is historical: this function does **not** clear the renderers list, it only marks
invalidation; the list is really cleared by `close` / `detach_owner`.

Why the snapshot is no longer cleared: `clear_renderers()` is triggered **several times** by one host
edit (8 call sites in `ara/model.rs`). After clearing `current`, the read closure of `copy_block_at`
returns `0.0` per sample while bound instances are fixed at `layered == false`, so **every audio
block is pure zero**; the user hears "sometimes no sound at all". Clearing plus background synthesis
is further stacked with the version re-check drop of `prepare_job` (`extension.rs`), and the window
can last as long as one neural synthesis.

Keeping the previous snapshot is always better than silence: it corresponds to the last stable state,
`publish` atomically replaces `current` after the new snapshot is computed, and the audio thread's
`enter()` gets either the old one or the new one, never an empty one. What should really be cleared is
"this instance never renders again", handled by `close` and `ExtensionOwner::stop_editor`, which call
`revoke_snapshots`.

Why `ready` still falls back: `ready` answers "can we re-layout and publish now", which during a host
edit is really no; keeping it true would misjudge "not re-laid out yet" as "already ready". It is a
different question from "is the published snapshot still there" and this round only changed the
latter.

## `DocumentSession::note_render_geometry_changed`

A pure geometry change (host move / trim) makes the published snapshot no longer match the current
timeline, but the re-layout must be timer-driven: calling `prepare()` directly on the inventory
refresh call stack self-deadlocks (that stack may be on the session actor, while `prepare` posts back
to the same actor).

## `DocumentSession::invalidate_render_input`

Why it must be document-level and walk all owners: `render_epoch` is this document's shared counter,
but "who found the change" and "who holds the snapshot" are **not the same instance** with several
instances. REAPER manages ARA instances per track: the instance holding the webview and the 20 ms
timer is the editor/view instance (`role == 2`), while the one whose snapshot the audio callback reads
is the playback render instance (`role == 1`). If the finding side only did `self.prepare()`, the
editor instance would return at once on the `!renders_playback()` first line of `prepare()`
(`extension.rs`) and the playback instance would **never be notified**; so the waveform updates but
the sound does not, until the user makes an edit (the edit path happens to walk all owners) and it
recovers "by coincidence".

Why the snapshot is not cleared here: invalidation only needs `PreparedVersion` to stop matching (it
contains `epoch`) so `prepare_job` does not return early; clearing the snapshot creates a silent hole
while re-layout is asynchronous.

Why it does **not** take `transaction`: this is a notification, not a change that must commit
atomically with document state: it advances one atomic counter and enumerates owners. `prepare_job`
re-validates all versions in its own transaction, so taking the transaction here gives no
correctness benefit but grabs the document lock once more on this 20 ms timer path, and would stop
callers from "holding the transaction to block background rendering" (tests and offline setup rely on
that trick). The lock order is simpler too: this function takes only `renderers` and does not take
part in the "transaction -> renderers" nesting.

## `DocumentSession::notify_render_input_changed`

Why it no longer "walks all owners to prepare": that was O(N) deliveries, and N is decided by the host:
REAPER builds one instance per playback region, so 52 items on one track is 53 instances. More
importantly the old `prepare()` **waited on the caller thread** for the first snapshot: one
`endEditing` became a 53 x 250 ms "wait budget", and this call chain is on the host's message pump.
One import on site stalled 5.67 s and was judged `AppHangB1`, which is exactly this bill. Now the
notification is O(N) two atomic writes and one conditional post (not queued again when a job is already
running or pending), and **no** path waits; who really needs a recompute is decided by each instance's
own version gate.

Why the bypass cache is refreshed first: whether the re-layout really happens depends on each owner's
own cached bypass reading; while the cache is still old, the just-unbypassed instance returns at once
with "I am bypassed", and the user still has no sound after unbypassing.

## `DocumentSession::host_bypass`

Why "derived" and not "store one cell": bypass is a property of **each FX**, and one ARA document can
have several tracks with one instance each (one `ModelHandle` per document, all instances bound to the
same document). Writing the conclusion into a shared cell lets "track 1 is bypassed" and "track 2 is
not" overwrite each other: the reading jumps between two values every round, each jump invalidates the
render input, so every instance recomputes a whole neural synthesis every 100 ms (what the user sees
as "infinite rendering"), and track 2 goes silent together with track 1.

So only **each instance's own reading** is read and composed with `fx_state::combine`: the project
counts as silent only if all instances **that have a reading** are definitely bypassed.

Why "has no reading" counts as a vote too: the previous version treated instances "never sampled" as
a veto (`Unknown` means render as usual). REAPER's playback instances are built on demand per item;
they have no view timer and are not swept by the model settle when the user presses bypass, so in a
project where **all instances are bypassed**, as soon as one freshly built playback instance is not
sampled yet the conclusion stays `Unknown` forever and the gate stays open. The user sees "bypassed
but still rendering". Now "no reading" is an abstention (see `ExtensionOwner::fresh_host_bypass`) and
not a veto.

## `DocumentSession::bypass_sample`

Why the vote sources are exposed: "bypassed but still rendering" can only be answered by this table:
**nobody voted bypass** (instance not sampled), **someone voted against** (the reading is `active`),
or **the vote expired** (age above `BYPASS_VERDICT_TTL`). The three causes need completely different
cures and in the old log they looked identical: the same rate-limit key, the same `[throttled]` line,
nothing to see.

Why no "playback instance / editor instance" split: bypass is a property of **this FX**, and the
editor instance and the playback instance of an FX read the same TrackFX record. Filtering out the
editor instance by role drops the only vote that can speak while the playback instance is not sampled
yet, which is exactly where the previous version of the gate failed. "Track 1 bypassed, track 2
normal" in a multi-track project still holds: track 2's instance says `active`.

## `DocumentSession::service_host_bypass_samples`

Why this channel must exist: two of the three sampling points cover only **visible** instances: the
view timer (`poll_host_bypass`, which needs an open window) and the model settle
(`refresh_host_state_for_model`, which needs the host to change the model). REAPER's playback
instances have neither, so after the user presses bypass its cache can stay at "active from the last
sampling", while the render gate takes exactly it as the criterion (the user-reported "bypassed but
still rendering").

Why one per round: the instance count is decided by the host and every sample is a host-thread round
trip (worst case 250 ms). One per round with a 750 ms interval goes around a few instances in a few
seconds while neither the audio thread nor the UI thread is held up. Instances not reached are
covered by validity: an expired reading means abstention (render as usual), never silencing a track
because the queue did not reach it.

Why back off to 3 s for instances that never read: such instances either come from a host that gives
no such API family at all (a wasted host round trip every time) or the FX cannot be found on this
track. The heartbeat runs on the session actor, and paying a worst-case 250 ms block every 750 ms is
enough to queue UI commands. What really needs "always know" is the instance that **has read** before
(bypass transitions); for never-read ones, slower costs nothing. Why `sample_host_bypass` and not
`refresh_host_bypass_cache`: the two actions of a bypass transition (drop the queue on entering bypass,
re-layout on leaving) must happen at the same place as the sampling, otherwise "no sound after
unbypassing" returns in another form.

## `DocumentSession::note_render_epoch_pressure`

Threshold 8: one normal edit round has at most two or three (source materialisation / fact change /
bypass transition); 8 per second already says some criterion reads "unchanged" as "changed", and every
one means a full recompute.

## `DocumentSession::revoke_snapshots`

Do **not** touch `model_settled` here: revoking PCM is an **input** problem, not a model problem. Why
it must be written down explicitly: the old implementation pressed `ready` back to `false` here, so
the **exit** of `apply_workspace_edits_with_progress` read "not ready" and judged a finished product
`Conflict: host model changed` (code 17): the snapshot not published, waveform and sound gone
together, after 8 retries the editor side backed off to 5 seconds and then restarted every 5 seconds.
The 1.4 seconds of field case E6 were exactly this, a temporary event unrelated to this job.

Who answers "can this version still be reused": the ticket, `edit / model / epoch` in
`render_ticket_locked()`. The line above already advanced `epoch`, so the exit's ticket comparison
naturally voids this product, which is **right**: it says "what I computed is outdated", not "the host
model changed". The two mean completely different things to the user: the former needs one re-layout,
the latter needs an error.

T1: this is also a "host-side change" (source access revoked / source content changed) and must leave
the observation time exactly as `clear_renderers()` does; missing it lets `ensure_loaded` judge the
not-ready window caused by `refresh_source_pcm` a real conflict.

Why a **hard clear** here and not only a generation advance: `revoke_renderers()` means "the host
revoked source access / source content changed", and continuing to play the old snapshot plays a
render result that is no longer valid. What is called frequently and must **not** cause silence is
`clear_renderers()` (one host edit triggers it several times), which was changed to only
`invalidate_generation()`. And the product being gone, stop claiming this version was computed:
otherwise the next round's version gate thinks "this version was already published" and still skips the
recompute after the input recovers, so the user hears "after unmuting this stretch still has no sound".

## `DocumentSession::realtime_playing`

Whether a content update revokes the render permission **at once** depends on whether anyone is
listening at that moment. Revoking a snapshot during playback gives the user a hole; the "old snapshot"
corresponds to the previous version of the content, the same existing discipline as `StaleProcessed`.

## `DocumentSession::note_region_rejection`

Why the real cause must be kept: a failed `create_playback_region` shows to the host only as a null
region, and the plugin side's only trace is an error log line. Connected into the status chain,
`decorate_host_audio` can turn `awaiting_regions` into `region_rejected`, and the user sees "the
plugin refused" rather than "still waiting".

## `DocumentSession::live_controller_keys`

When `bind` gets a controller ref that is not in the table it must be visible at a glance whether "the
table has no new document at all" or "the new document used another ref". Only the first few are
returned to keep multiple projects / odd hosts from flooding the log.

## `input_verdict_tests`

`usable_pcm_outranks_a_missing_sample_access_grant` is the "two truths" seam: `authorized=0
published=0` while `pcm=1` (the real REAPER-Linux shape). The old criterion gave `AwaitingSamples` for
such input, so the editor believed the material had never arrived; the new criterion must go by the PCM
that can sound. `an_empty_document_still_reports_what_it_is_waiting_for` keeps "waiting for regions" /
"waiting for samples" from being swallowed by the new criterion.
