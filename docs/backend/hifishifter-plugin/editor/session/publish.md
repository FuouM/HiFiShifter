# publish.rs

Source: `backend/hifishifter-plugin/src/editor/session/publish.rs`

Outbound publish-domain commands of `EditorSession`: outbound delivery of the UI timeline,
playhead and apply state, and display waveform retention. The budget / dedupe / latest-wins
semantics of the outbound bridge are concentrated in this layer. The methods were moved
mechanically from the giant `impl` block of `session.rs`; semantics are unchanged.

## `WAVEFORM_MISS_ROUNDS`

3 rounds: a structural edit (paste / delete / split) leaves the inventory incomplete for 1-2
rounds; 3 rounds give re-connection a clear window and still let "really deleted" be reclaimed
within about 60 ms.

## `EditorSession::publish_ui_index`

Call it at every publish point where "timeline content may have changed". An extra call only
rebuilds a few hundred bytes of index; a missed one shows as "close gaps computes wrong offsets /
rename says it is not the active take".

## `EditorSession::publish_host_tracks`

Why a separate publish rather than part of `publish_ui_index`: the latter runs whenever "derived
data changed", while this snapshot's input is `document.ui_tracks`, which only changes when the
inventory is re-projected; putting it on the hot path would clone the whole inventory (items /
takes) every round for readers that never use it. Why it re-keys by `track.id`: `ui_tracks` is keyed
by **host GUID**, while all callers hold the editor track id (`host-track-{guid}`, see
`UiTrack::id`); copying that table would make every lookup miss, and a miss shows as "target track
is not in the host inventory", not as a compile error.

## `EditorSession::host_track`

Looked up by id rather than handing out the whole table: callers only need "this track's write
target / ordering", and the table belongs to the session; handing out a reference would let the
caller decide how long the lock lives (same reason as `with_workspace`).

## `EditorSession::refresh_display_from_document`

Tickets must advance together: this view is "what the editor read just now". Without syncing
`loaded`, the next commit's delta baseline lags a generation (treating host geometry differences
as user changes) and the render entry would get stale edit/model/scope.

## `EditorSession::publish_timeline_derived`

Why the version advances only on a **real change**: this function is called every round by the
render entry in `complete_cached_analysis`, and the Capture render version gate reads
`timeline_revision`. If it advanced unconditionally, a render that has just finished would bump the
version again and the next round would judge "input changed" and re-render: a self-exciting loop in
which the status bar would show "rendering" forever. When the content did not change even
`revision_bumps_publish` must not rise: its purpose is to separate "an internal path advances the
version every round" from the healthy state (see `log_revision_bumps`).

Why the render fingerprint rather than the GUI fingerprint: the only reader of this fingerprint is
"re-render?", and render inputs are the curves themselves, without analysis keys. Both the presence
bit and the string of the keys used to go into this hash, so one INVALIDATE (key cleared and refilled
by the cache assembly with the **same curves**) or one reload clearing keys advanced the fingerprint,
the version gate never caught up, and every playback / reload queued a real render with bit-identical
output (REAPER 23:40:34, and VEGAS 23:43:56 to 23:44:30 where 30 s made 15 mixdowns). Curve changes
still advance it, so no real recompute is missed. `pitch_assembly_partial` stays in the hash: it marks
"assembly has not settled" and the curve at that moment is not final.

## `EditorSession::refresh_ui_geometry`

`adopt_view` is true only on the `refresh_host` path, where a baseline swap is needed right after the
patch; the call inside `ensure_loaded` passes false because its end overrides with the snapshot's own
view, and fetching again would only waste one projection.

- **Both generations must be compared.** Geometry unchanged but content changed (assembly publish /
  source state change / fade projection after host write-back) is exactly the class that must be
  repaired; looking only at geometry would never redraw it.
- **A patch, not a replacement** (see `FadeProjection`): only clips whose host geometry can speak
  this round are in the patch; clips not in it **keep the host truth the inventory just wrote**. The
  old code overlaid the whole workspace timeline, whose fade values are 0 after assembly re-runs, so
  as soon as the host geometry cache was invalidated (an assembly publish does that) **all** clips'
  fade envelopes flashed back to length 0. Why `muted` / `gain` / `take.gain` are no longer copied:
  `present_host_inventory` above already wrote muted and gain from the same `UiItem`, and
  `take.gain = clip.gain` violated the `decorate_item_gain` contract (take gain is **another knob**,
  not to be replaced by item gain). The fade patch does only its own job.
- **The readout must be written after the timeline is released.** `emit_limited_key` has its own
  lock, and "taking another lock inside the timeline scope" was already a mistake once (see the module
  docs of `sync`).
- **The warn must be rate limited.** This path is driven by the 20 ms view timer and "the workspace
  track identity has not grown yet" can hold for hundreds of milliseconds to seconds. A per-round
  `warn!` left 3493 lines of the same message in one field log, drowning the useful ones, while the
  information was only "still waiting". With per-key rate limiting a window shows one line, with the
  count of suppressed lines on the next written one (see `emit_limited_key`).
- **Geometry changed means the original line re-assembles at once** (see `pitch_ledger`: the layout
  key is the only answer to "which placement this curve belongs to"). It must be here, not wait for the
  GUI to fetch parameters: re-assembly was driven only by `get_param_frames` (the frontend's 20 ms
  polling); with the parameter panel closed, a move / stretch did **not** update the original line
  (the user sees "the line does not move" and the reference F0 for rendering is stale too). A geometry
  transaction is the **only** producer of the fact "layout changed", so assembly must hang after it.
- **The version must advance only after adopt succeeds.** Otherwise one failed adopt pushes
  `ui_geometry_version` to the latest and every later round returns early: the session stays on the old
  array forever ("after switching screens the parameter line rolled back"). Inventory and full load both
  rebuild Takes and must use the same restore entry.
- **Take facts are geometry too.** The inventory rewrote the clip's direction / Loop / window, so the
  atlas geometry changed, the view (`edits.params`) must be rebuilt and the baseline replaced; otherwise
  the next commit would use "the array under the old direction" as its baseline, which is the shape of
  "after changing reverse, editing a parameter shifts the whole line".
- **Write point B.** A rebuilt view must land on **the array the GUI reads**. Without this line "move
  item" moves the clip and leaves the curve in place (the user's "parameter line does not follow"),
  while "split" bumps edit/scope and goes through a whole reload, looking right: the two paths diverge
  here. The view's parameters **are** this round's complete display (baseline + edits), so install them
  whole, mapping the id space (see `install_document_params`).
- **Same discipline as `ui_geometry_version`:** advance **after a successful projection**, leave failure
  to the next round. The presentation revision is re-read here instead of using the snapshot at function
  start: a generation arriving during projection must wait for the next round (or it would be silently
  swallowed, and the UI would miss one update forever).
- **Geometry changes must re-send reference curves.** This incremental path used to **never** call
  `emit_clip_pitch_data_if_changed`; only the full reload (`ensure_loaded`) did. A move (source window
  unchanged) looked fine, while after stretch / trim / split (source window changed) the old curve was
  judged stale by the frontend and the fetch only recognizes "no curve at all", so the reference line
  disappeared permanently. It must come after `reconcile_parameter_geometry` /
  `install_document_params`, since curves are built from the clips of the **new geometry**.

## `EditorSession::retain_display_waveforms`

Two disciplines:

1. **Absence is not deletion.** Evict only when "this round's enumeration is complete" and the clip has
   been absent for [`WAVEFORM_MISS_ROUNDS`] consecutive rounds. `ui_tracks` can be incomplete
   (authorization jitter / folder descendant read failure / region not re-sent yet); treating one absence
   as deletion makes "mute an item and un-mute" lose the waveform permanently.
2. **Recovery has two sources**: the cache, and the PCM identity in `edit_sources`. After the cache was
   evicted, or is empty after a session rebuild, the waveform can still be recovered from the fact "this
   instance holds the samples of this source", instead of staying on the "waiting for REAPER to provide
   audio" placeholder.

Details inside:

- **Compute the PCM index first, then take `ui_tracks`**: same lock order as `present_host_inventory`
  (`region_items` / `edit_sources` first, `ui_tracks` after); the reverse is a deadlock window.
- **"Not seen this round" is never deletion evidence.** `ui_tracks` can become entirely empty under
  authorization jitter / folder descendant read failure / region not re-sent while `complete` may still
  be true (it answers "the enumerator believes it covered all objects", not "the inventory is
  non-empty"). The field line `kept=0 evicted=52 complete=true` came exactly from that: one mute cleared
  all waveforms and only placeholders remained on un-mute. The only real deletion criterion: **this clip
  is no longer on the timeline**.
- **T-C3: any clip that lost its source this round reuses the previous display waveform, not only mute.**
  A placeholder ("waiting for the host to provide audio") and "a slightly old waveform" are experiences
  of totally different order: the former makes the user think the clip is broken, the latter is a brief
  content staleness. The cache key includes the take GUID, so a swapped take never reuses an old waveform.
- **The recovery criterion is "this clip has no waveform now", not "it has no source".** The old criterion
  `source_path.is_none()` assumed "has source implies has waveform", but waveforms can only come from
  `media_facts`. On un-mute `present_host_inventory` writes `source_path` back (authorization is still
  there), so the clip was skipped while the cache had been evicted the previous round: "clip has a source
  but no waveform", and the UI stayed on the "waiting for REAPER to provide audio" placeholder.
- **Do not overwrite an existing source.** The path in the cache may be older than the inventory (take
  swap / materialized path changed); only fill the **missing** field. `facts.source_id` is an ARA
  persistent id, not a file path; it is the only usable identity (the render side recognizes it) when the
  clip has no source at all.
- **Second source: the PCM identity held by this instance** still holds after cache eviction / session
  rebuild, because it comes from `region -> audio_source -> edit_sources`, a document-level fact.
- **Why print "who has no waveform".** The line only answered "how many are left in the cache" while the
  user reported "this clip has no waveform"; the difference between the two numbers is the **list**: with
  52 clips and 30 cached, which 22 are empty can only be said here. At most 8: more would not be read,
  and 8 are enough to say "whole track or scattered".
- **Edge triggered**: this function is called twice per publish (payload, render), writing one reading as
  two lines and doubling the field noise; deduping by verdict writes only when "the cache really changed".

## `EditorSession::host_clock`, `publish_duration`

`transport()` and `playback_state()` used to read only the **document** clock, and the Capture form has no
document, so both returned `(0, false)` forever: the plugin UI's play cursor was pinned at 0 and thought
the host never played, while the host position was always written (`observe_transport` writes the owner's
clock on **every audio block**) and no command read it. The owner's clock is guaranteed to have a value
here because `setupProcessing` loads it (see the call site of `ExtensionOwner::arm_capture_rendering`),
a deterministic moment before any `process`, independent of whether a window is open.

`publish_duration` writes both the local atomic and the host clock: `playback_state` (polling) reads the
local one, while pushed payloads are built by the GUI thread directly from the clock and cannot reach the
session. The two channels must have the **same shape**, or the frontend reducer would write two
implementations of one semantics (that is exactly why the push channel "dies entirely when `ok` is
missing").

## `EditorSession::playback_state`

Why the payload carries `position_source`: "position is 0" has four meanings (see `Provenance`), while the
UI draws them all as the same vertical line. Handing out the source and age together means the next field
investigation need not infer from "the cursor does not move" whether the host did not give it or we did not
read it. `host_authoritative` is reported honestly rather than always true: "the position above comes from
the host". Under Capture the clock comes from the owner (also host-written), so it is true; with neither it
is false and the frontend knows that 0 is not "host at 0". Push and polling are two sources of one semantics
and share one out-of-order criterion: if only polling carried a sequence, a late push could still pull the
cursor back.

## `EditorSession::emit`

Filter only, never delete. Deleting a view is the duty of `revoke_closed_views` / `close`, which **also close
the reply port** when they delete. The old way of deleting here had two consequences: the view was silently
dropped (the frontend waited forever for a reply that never comes while `enqueue` / `response` believed it
alive), and the contract "synchronous revocation on component stop" held only sometimes (an actor `emit`
colliding with stop would win). A notification path must not change session state.

## `EditorSession::params_revision`

It lives on the session because both writers are in the session: curve writes (`mark_dirty`) and a baseline
really changing (`note_analysis_baseline_published`). Putting it on the document would make "which original
line should this track draw now" a consistency problem across two objects, while it is a presentation fact of
the session.

## `EditorSession::mark_metadata_dirty` / `notify_timeline`

Reuses the refresh event the GUI already subscribes to; shared track selection / curve changes make all
views re-fetch one authoritative payload. **No notification when the content is unchanged**: the criterion is
[`Self::published_fingerprint`]; as long as what the user can see is unchanged, the frontend's copy is the
latest and asking it to fetch again only builds one more object graph. This criterion is the **only** exit of
the loop "notify -> frontend re-fetch -> re-fetch pushes upstream -> notify again". `timeline_revision` is
the union of edits and publishes.

Marking dirty goes through the document-level list (`DocumentSession::mark_host_dirty`), which iterates the
same table `flush_all_dirty()` flushes. The old code marked by `view.route` while flushing went through
`live_links()`; the two lists only coincide when the view happened to be registered, so the mark could land
on an object nobody would ever flush (symptom two, cause A). The view's own link is still marked once more:
`mark_host_dirty` only recognizes the "owner -> document" relation; before binding (frontend just connected,
not `bind`-ed yet) it cannot see this link while that edit really happened. Marking twice is idempotent.

## `EditorSession::emit_state`

Order: store the cache first, then deliver the event. Event delivery can fail (queue full / view closed),
while the cache is the only read source of the 250 ms poll of the status bar and must always have a value to
answer.

## `EditorSession::apply_state`

- **Why "no cache answers busy" rather than "no cache computes it now".** Computing now means going back to
  `state()`, that is to the timeline/document locks that deadlock with edit commands. Better to let the
  frontend wait one beat (it polls every 250 ms anyway) than create an ABBA on the GUI thread.
- **The five render readings must be recomputed on every read.** In the cache they only reflect the moment
  of "the last command end": when a render starts and ends between two commands the cache is `false`
  throughout; conversely, if the cache stays on "rendering" it keeps reporting a job that ended long ago. The
  poller (4 Hz) asks "is it rendering **now**", so these five values are re-read every time. They are atomics
  / a few numbers behind leaf locks, as cheap as an `Arc` clone, while the other fields (the whole authority
  snapshot of `param_health`, `edit_health`, `audible_state`) are still computed only by the actor at command
  end, so the ABBA reasoning is untouched.
- **`audible_state` must be recomputed together with `render_audible_stale`.** It is a four-tier string and two
  of the tiers are decided by the render readings (see `state()`); overriding only `render_audible_stale` while
  keeping the cached `audible_state` makes one payload contradict itself: the left status chip reads the former,
  the right one the latter, and the two sentences are not about the same thing. The remaining two tiers
  (`awaiting-analysis` / `current`) need only the cached `analysis_pending`.

## `EditorSession::busy_apply_state`

Why `busy` and not an error: a freshly inserted session that has run no command yet is **not** a fault. Answering
`Err` would paint a red bar on the status bar (`not applied yet: BackendInvokeError: ...`) while the user did
nothing wrong. A same-shape payload lets the frontend need no special case: it only recognizes one more `busy`
bit.
