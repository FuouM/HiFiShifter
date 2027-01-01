# session.rs

Source: `backend/hifishifter-plugin/src/editor/session.rs`

The real-ARA document shares one editing command actor with the UI: the UI only enqueues, and
analysis, file I/O and offline rendering never run in the audio or UI callbacks. This file holds
the type truth of the session: constants, the supporting types (`Job`, `Stage`, `UiSink`, ...),
the `EditorSession` struct, and the `Drop` / `ParamHost` / `MidiImportHost` impls. The
`impl EditorSession` blocks are split by domain into the child modules (`actor`, `analysis`,
`host`, `import`, `params`, `publish`, `render`). Behaviour tests live in `session/*_tests.rs`
(`tests.rs` is gated by the `test-support` feature).

## `RENDER_RETRY_BUDGET`

How many consecutive real render failures are retried quickly before the actor backs off and
hands the error to the status bar.

- **Why there is a cap.** The failure path used to set only a 150 ms / 1 s `deadline`, and the
  next round called `start_render`, which emits `active:true` first. A failure that never
  converges therefore flooded back at ~1 Hz forever and the user saw "rendering" in the lower
  left permanently. With a cap, a failure streak turns into a stable error readout (the
  frontend `PluginApplyStatus` "not applied yet: {error}").
- **Why only real errors count.** `"pitch analysis pending"` is a normal in-flight state, not a
  failure: analysing several minutes of material can legitimately take long. Counting it would
  misread "slow" as "not converging" and give up early. It is bounded separately by *time*
  through `RetryState::analysis_pending_since`.
- **Why exhausting the budget only backs off.** Exhaustion used to set `settled = true`, after
  which auto render never started again until the next user action. But 8 retries at 150 ms
  measure "the host kept changing for 1.2 s", not "this can never succeed". On Cubase 15 a
  single transient `unsupported host position` failed 8 times and froze the UI on the old
  version permanently (log line `gave up after 8 attempts`). Backing off to
  `RENDER_RETRY_BACKOFF` lets the render converge once the host is quiet, while the error
  readout (`render_error`) is still written, so there is no "looks busy but is dead" state.

## `RENDER_RETRY_BACKOFF`

Retry interval after the budget is exhausted (0.2 Hz). It is still a retry, not a terminal
state, but long enough for the host to close its edit transaction. Terminal errors (panic
poisoning, document closed, lease revoked) have their own checks in the actor loop and are not
affected by this constant.

## `RENDER_VISIBLE_AFTER_MS`

How long a render round must last before it deserves the status bar.

"Has a task" does not mean "is rendering": `render_task` exists in **every** render attempt,
including empty rounds that return `Nothing` after a dozen milliseconds. While the host drags a
clip it publishes an empty model every few hundred milliseconds and the actor retries at
`RENDER_RETRY_INTERVAL`, so task objects were created and destroyed at ~7 Hz. The state
snapshot refreshes only at the end of a command, so any UI interaction (zoom, scroll) sampled a
few of them and the lower-left "rendering" label flickered. Invisible work must not have a
readout: the threshold is far above an empty round trip and far below what a person can notice.

## `SourceCheck`

The three answers of the waveform authorization check (`EditorSession::check_source`). The gap
between `Ready` and `Denied` is not an error but *timing*: a source we just imported is only
authorized once the host builds its region. Reporting it as denied would make the frontend
record a permanent failure.

## `IMPORT_STALL_AFTER`

How long a pending import may go unclaimed by ARA before the user is told "the host item was
created but the audio did not arrive". The field value is 100-300 ms, so 60 s only triggers
when, for example, the user undid the import in the host. It deliberately does not rewrite the
receipt or delete the placeholder: that item really exists in the host.

## `ANALYSIS_PENDING_CEILING`

The absolute cap on "pitch analysis pending": past it the actor stops waiting for that root and
renders anyway.

- **Why a single cap.** An older rule treated "no worker for 2 s" as "not converging". It asked
  this session's own worker table, and "not in the table" is true in two perfectly normal
  situations (the task was just queued, or another session is analysing the same content), so
  it declared a normal wait dead and stopped auto render for good. Whether to wait is now
  answered by the kernel gate (`pitch_analysis_can_run`), so waiting always has a reason; only a
  cap remains to bound a *truly stuck* analysis (backend initialization failed, worker blocked).
- **Why "stop waiting for it", not "stop rendering".** Stopping the render as well is the worst
  option: the user hears no result and sees no progress. At the cap the root is recorded in
  `analysis_abandoned` and rendering proceeds with the kernel's established fallback when the
  original line is missing. Degraded output beats a wait that can never be satisfied.

## `ANALYSIS_PENDING_RETRY`

Retry interval for "pitch analysis pending". `start_render` runs `prepare_apply` first, which
calls `complete_cached_analysis` (re-assembles the original line per root, not cheap). A 150 ms
hot retry repeats that 6-7 times per second during slow analysis and starves the single-threaded
actor, showing up as **unrelated UI commands timing out after 5 s**. Analysis is slow anyway, so
1 s polling is enough, and as soon as analysis makes progress `refresh_analysis()` re-arms the
retry to 150 ms.

## `STALE_SYLLABLE_ANALYSIS`

The stable wording of the terminal error returned when the current Clip/Take identity rejects a
syllable analysis result. The producer (`Self::commit_syllable_value`) and the classifier (the
receipt branch that marks a stale result `errorKind: "terminal"`) are at opposite ends of the
file and used to each hold a literal. Changing either wording made the terminal error look
transient, so the frontend retried a result that could never succeed. The producer appends a
context suffix such as `: clip removed` and the classifier matches by substring; the constant
guarantees the substring exists. (Same discipline as the constants in `editor::errors`, but both
sides live in this file so no protocol code is needed.)

## `RenderAction`

Disposition after a failed render attempt. The enum used to have a `Settled` variant ("never
reschedule, never emit `active:true`") whose only source was the "analysis does not converge"
rule, and that rule was wrong (it asked this session's own worker table, see
`RetryState::classify`). Real failures are now always a backoff retry: the error readout is
written (the frontend shows "not applied yet: {error}"), and a transient host conflict
converges on its own once it settles. Terminal errors have their own checks in the actor loop.
So "auto render permanently stopped" no longer exists as a state.

## `RetryState::classify`

- **Why "no worker running" is no longer checked for "pitch analysis pending".** That check
  asked this session's own worker table and killed two normal situations: the analysis task was
  just queued (not in the table yet), and another session was analysing the same source file
  (`GLOBAL_CLIP_PITCH_INFLIGHT` de-duplicates; the result lands in the global cache and this
  session's assembly still finds it). Killing it meant `settled`: auto render never started,
  the status bar stayed on "applying automatically", and the line the user drew never took
  effect. The kernel gate now answers "should we wait" (true only when a task will really
  produce output, see `pitch_analysis_can_run`), so only an absolute cap remains for stuck
  tasks.
- **Why the cap abandons the wait, not the render.** When analysis is stuck (for example the
  vocoder / analysis backend failed to initialize), stopping the render too leaves the user
  with no result and no progress. Instead the render is let through (the kernel has fallback
  semantics for a missing original line) and the root is recorded in `analysis_abandoned` so
  later renders do not wait for it again.
- **"Superseded" is not an error.** If the user edits again or the host delivers new geometry
  during a render, the result is discarded and rescheduled at once. Counting it in `streak`
  would push continuous editing into a 5 s backoff ("I drew it and nothing plays for ages").
  Only real failures (render error, publish failure) deserve backoff.

## `render_retry_action`

Pure so that the interval after budget exhaustion can be asserted cheaply: `classify` needs a
whole `EditorSession` and the other branches depend on analysis worker state. It pins "budget
exhausted is only a backoff, not a permanent stop" (see `RENDER_RETRY_BUDGET`).

## `Job::EnqueueSyllableAnalysis`

A GUI request from ARA/VST3 first enters the actor, which freezes a snapshot; the worker then
only receives owned data. Submitting a slow task directly from the outer `enqueue` would touch
the session lock on the UI thread: `begin_syllable_analysis` reads the timeline, validates the
authorized path and registers the in-flight entry, all of which belong to the actor. Doing it
outside would break the review boundary and hide the real dispatch between two threads.

## `Job::EnqueuePitchMidiExport`

The pitch MIDI export needs the session's timeline and also minutes of inference. The actor clones the
timeline, answers its queue slot at once and passes the frozen copy to the slow lane, so edits made
during the export neither wait for it nor change what it writes.

## `Job::Wake`

Wakes the actor back to the top of its loop without carrying a command or advancing any ticket.
`request_reload` must be seen immediately but is not a user edit. It used to borrow the
`submitted` ticket to wake the actor, which pushed the ledger to a position `processed` could
never reach (see the note on `request_reload`). A dedicated wake separates "waking up" from
"bookkeeping".

## `SyllableBatchSlot`

One slot per clip of a batch request, in the caller's order. The batch receipt must match the
request order: the frontend merges by `clipId`, so reordering would not lose data, but clips
that are "already current" never pass the slow lane and must share one ordering source with the
clips that really compute. Slots encode the three states (immediate result / pending compute /
duplicate request) in the type, so commit walks them once, in order.

## `Stage`

Phase of a background apply job. Progress must carry the phase: between the mixdown finishing
(`MixdownProgress::finish()` calls `emit(1.0)`) and the snapshot actually being published
(publish + `record_prepared`) there is a gap, while `rendering_active` only clears when the job
ends. Without a phase name that gap showed "rendering 100%" for up to hundreds of milliseconds,
a falsehood (user report: "progress is either missing or stuck at 100%"). Now only
`Synthesizing` carries a percentage:

- `Preparing` - materializing sources / checking budget; progress is unknown but the phase is
  explicit.
- `Synthesizing` - a real 0..1 reading.
- `Publishing` - the mix is done and being published; a percentage here would be the falsehood.

## `RegisteredView::route_is_live`

The single criterion for "this view should be dropped" (component still alive, still pointing at
this document, binding generation unchanged). Two discoverers exist: `revoke_closed_views`
(sweeps when the component stops) and `emit` (cleans up on each event). Two copies of the
criterion would *diverge in behaviour*: `emit` once removed the view from the table without
closing its reply port, so when a component stop raced an actor `emit`, the view was dropped
silently and the frontend waited forever for a reply while `enqueue` / `response` believed it
was alive.

## `RENDER_ERROR_SHORT_MAX`

Maximum characters of the one-line status-bar text. The status bar is one row; longer text
pushes the buttons out and nobody reads a screenful anyway. The limit is enforced at the
producer so the frontend does not truncate.

## `render_error_is_new`

Pure function behind "keep only one log line per identical error"; buried in a lock it could
only be trusted by reading the code.

## `Loaded::view`

The workspace view (fingerprint + per-root-track parameters) the editor last *read*. `None`
means this session has never read the workspace; the commit gate uses it to give an actionable
message instead of mixing "never read" with "read but the baseline was lost" into one
`no baseline`.

## `AUTO_PITCH_WRITE_QUIET`

Quiet window after the last pitch edit before the take pitch is written. With a 100 ms
heartbeat the total delay is about 0.5 s, which feels like "following along", while normal
pauses inside a gesture (lifting the hand to change tool, glancing at the screen) are longer
than 400 ms, so one gesture writes to the host once.

## `AUTO_PITCH_WRITE_BATCH`

Maximum clips emitted per round (see the batch description on
`EditorSession::service_auto_pitch_write`). Before the cap, one heartbeat wrote 52 clips, each
needing a host chunk read, an envelope write, then `UpdateItem` + `UpdateArrange`, and the
latter synchronously calls back all 53 ARA instances. The actor was held for 4.3 s, no render
command could enter and the host play position froze for 4311 ms. With 8 per slice the actor is
only held briefly every 100 ms and serves render and GUI commands in between; 52 clips converge
within 7 heartbeats (about 0.7 s) and the user-visible stall is gone.

## `AUTO_PITCH_WRITE_SLICE_GAP`

Yield gap between two slices. The heartbeat itself is 100 ms, but if `due` were set to "now" the
next beat would immediately emit another slice. A 50 ms gap lets the render / command queue
actually interleave. This is how auto write runs "in parallel with rendering": not with
threads, but by chopping the actor's occupancy into small pieces.

## `AUTO_PITCH_WRITE_NO_ENVELOPE`

Fingerprint value of the "envelope cannot be computed" state. It must be a definite value:
clips whose analysis has not landed are computed as "no envelope" every round, and if that were
treated as "different from everything" they would re-enter the batch each round although the
export side skips them anyway.

## `AutoPitchWrite`

Bookkeeping for "auto write take pitch" (consumed in `EditorSession::service_auto_pitch_write`).

- **Why the state lives on the session.** It answers "which clip on this *timeline* has an
  envelope out of sync with the pitch line". The timeline, the envelope math and the host take
  are all session-level facts; another project is another state.
- **Why fingerprints per clip instead of marking tracks dirty.** A track usually carries many
  clips and the user typically edits one. Per-track marking would rewrite every clip of the
  track (one host chunk read/write plus one item rebuild each). Fingerprints narrow writes to
  clips that really change, and give undo (unknown window) a usable criterion.
- `windows`: why a per-track *union* rather than per note: one drag writes hundreds of adjacent
  windows. The union only widens the candidate clips by a few frames, and the widening is
  absorbed by the fingerprint. Per note would let the pending list grow without bound.
- `sweep`: the "do not know what changed" case (undo / redo replace the whole authority). The
  scan set is then not all clips but **the ones we have written**: a clip we never wrote has no
  answer for "what should it be", and writing it proactively would do something the user never
  asked for.

## `is_pitch_curve_param`

Whether a curve change alters the pitch envelope that would be written into the take. Child
track cents count as well: the exported envelope is not the pitch line itself but the root
track's `pitch_edit` plus the child's cents/degree offset (via
`apply_child_pitch_offset_to_midi`) minus the original line (see
`compute_clip_export_pitch_offsets`). Child cents are a *separate* parameter curve
(`child_pitch_offset_cents@<track>`); changing it also changes the envelope, and to the user it
is a "pitch parameter" just like the pitch line.

## `auto_pitch_write_fingerprint`

Fingerprint of the envelope a clip would write to the host right now.

- **Why hash the computed envelope points instead of "a segment of the pitch line".** The
  envelope also depends on the original line, child cents, scale segmentation, the unvoiced
  fill level and clip geometry; if any changes, the written content differs. Hashing *what will
  be written* leaves one criterion: "are these bytes the same as last time".
- **An empty envelope also needs a non-zero value.** "Computable but nothing to write" (flat
  segment) and "not computable" are different: the former must really delete the host envelope,
  the latter must do nothing. The FNV offset basis for an empty point set is already non-zero,
  so the two are naturally distinguishable.

## `fnv1a_step`

Only "same or not" is needed here, not collision resistance.

## `SessionBacking`

Where this session's timeline and parameters come from. `EditorSession` once served only ARA:
the document was both the timeline source and the authority for geometry and undo. The Capture
form (no ARA from the host; audio recorded from the VST3 input bus) **never has a document**
but its editing UI must work, otherwise "record then process in the plugin" could not happen
(the user could not change pitch). The two differ in just two things, everything else (history,
parameters, analysis, waveforms, command dispatch) is shared:

- Where the timeline comes from: ARA is a host projection; Capture is the capture store.
- Who is the authority: for ARA, geometry and undo belong to the host; for Capture everything
  belongs to this session.

An enum was chosen over two fields because the two are mutually exclusive and almost every use
site first has to answer "do I have a document". The enum makes "Capture has no document" a
compile-time fact rather than an ignorable `Option`. Read it only through [`Self::document`] /
[`Self::require_document`].

## `UiClip`

A clip readable from the GUI thread (see `EditorSession::ui_clips`). It is not a whole
`TimelineState` because the host thread needs only four numbers and an identity; a full timeline
carries parameter-curve arrays (tens of MB), and this index is rebuilt on **every publish**, so a
clone would be a stall.

`midi_pitch_source` / `midi_preview`: why they are in this index. `edit_midi_take` on the host
thread must answer "is this clip a pitch source, and what are its preview settings", and it used
to take the `timeline` lock for that, which the session actor holds during a whole projection
(see `UiIndex`). Both are already known at publish time, so the host thread need not ask the
timeline again.

## `UiIndex`

The whole read-only index readable from the GUI thread: clips + selected track + BPM. All three
come from the same published timeline, and the host-thread commands (`close_track_gaps` /
`rename_clip_take` / `create_midi_item` / `import_midi_as_host_take` / `replace_midi_host_take`
/ `edit_midi_take`) need two or three of them. Three locks would give three inconsistent
windows ("selected track" and "does this clip exist" briefly contradicting each other, callers
guessing which is newer). One `Arc` swap provides all three; readers clone a single `Arc` and
hold it for nanoseconds.

## `EmittedClipPitch`

Identity of a reference curve already pushed. The fingerprint alone answers "did this clip's
geometry/content change", but the frontend must also answer "is this payload newer than the one
in hand". `seq` is the *emission order* and `source_window` says *which part of the source the
payload describes*; with any of the three missing, a late old reply overwrites the new curve
(field observation: after a stretch the reference line stayed stale permanently).

## `EditorTimelineLock`

The editor timeline lock is **not** part of the document lock-order graph (the five locks of
`DocumentSession`). The document order is `transaction -> edits -> timeline -> host facts`, but
`EditorSession.timeline` is a different object. Command paths often hold it first and then read
the document (for example `present_host_inventory` takes `document.edits`), while the workspace
path holds `document.edits` and then takes `document.timeline`. Ranking the editor timeline as
`Timeline` would misreport these two unrelated locks as a cycle. The wrapper keeps the lock and
poison recovery but deliberately does not register a rank. (The short warning stays inline in
the source.)

## `EditorSession::backing`

Why an enum and not two fields: see `SessionBacking`.

## `EditorSession::pending_capture_edits`

Capture user edits restored from component state, waiting to be laid over the next timeline
load. They live on the session rather than the owner because this is "data to apply to this
session's timeline", the same thing as the `kept` mechanism of `load_capture_timeline`. The
owner only stashes the byte blob while the session does not exist yet (see
`ExtensionOwner::pending_capture_edits`).

## `EditorSession::display_waveforms`

Display waveform cache: clip id -> (take GUID, last clip, consecutive absent rounds). It carries
an absence count because `ui_tracks` is an **incomplete** reading (authorization jitter, folder
descendant read failures, or a region not yet re-sent can drop an item for one round). Evicting
the cache on "not enumerated this round" caused: mute an item -> cache deleted -> un-mute, the
clip is back but `source_path` can only be restored from the cache -> stuck on the sourceless
placeholder forever. Only several **consecutive complete** enumerations with the item absent
count as deletion.

## `EditorSession::syllable_flights`

In-flight de-duplication table for syllable analysis, keyed by clip + take. It is
session-scoped, not global: analysis reads this session's authorized PCM, and two documents may
hold identically named clips that point at different sources. Scoping by session avoids merging
across documents and is cleared with the actor when the session closes.

## `EditorSession::superseded_syllables`

Analysis requests superseded by a later snapshot. Their results still come back to the actor,
but only to answer receipts: the source/request identity no longer matches, so they must never
overwrite the current timeline.

## `EditorSession::timeline_revision`

Timeline generation: advanced by **either** `mark_dirty` (edits) or `publish_timeline`
(publishing). The union is required because the Capture render version gate is based on it and
it must answer "did what the render reads change".

- `mark_dirty` covers the "edit" semantics but is not a necessary condition for a curve change:
  `convert_mix_param` converts the volume curve into a dyn curve and publishes it without
  marking dirty. Trusting only it would leave the version unchanged for that change, skip the
  render and the curve would never take effect (user report: "drawing a parameter line has no
  effect").
- `publish_timeline` covers "the timeline was published", the data the render actually reads.

The union is intentional: missing an advance is a silent "edit has no effect", while advancing
one extra time merely schedules one more render. But extra advances must come only from **real
content change**: `publish_timeline_derived` is called at the entry of a render round, and if it
advanced the version when nothing changed it would become a self-exciting loop ("render ends ->
version changes -> render again"; the user sees "rendering" forever).

## `EditorSession::revision_bumps_*`

Attribution counters ("B4"): which source advanced the render version (dirty / publish /
analysis). `timeline_revision` alone says "the version moved" but not who moved it. In field
debugging, "the user is editing (should re-render)" and "some internal path advances the
version every round (should not)" look identical in the log; for lack of this distinction a
previous round blamed 24 version bumps on pitch analysis when analysis had run only 3 times.

## `EditorSession::emitted_clip_pitch`

Identity of the reference curve last pushed to the frontend: clip id -> fingerprint (see
`pitch_analysis::curve::clip_pitch_emit_key`). It is stored per session because the curve is a function of
"what this clip's window looks like" and the window belongs to the session's own timeline
(namespaced ids). When the session swaps timelines the table is invalidated, which is the
intended semantics: every clip on the new timeline must be sent again.

## `EditorSession::pitch_assembly_pending`

Start of "original line waiting to be re-assembled" (root track id -> process-monotonic ms).

- **Why it lives on the session, not on the parameter entry.** `install_document_params`
  clones entries from the **document-side composed view** each round; that view is rebuilt by
  `RootBaseline::display()` and carries no runtime state such as "I lost my key this round".
  Putting it in the entry would reset it every round, yet "how long have we been waiting" is
  exactly what this reading is for.
- **Why it exists.** After `pitch_orig_key` is dropped the UI draws the original line as
  "unassembled" (semi-transparent), which is right provided the wait ends. When assembly does
  not converge for another reason (region cannot attach to an item, incomplete inventory), the
  wait becomes permanent: the user sees "after moving a clip the original line never updates"
  and the log only has one rate-limited `key-mismatch`.

## `EditorSession::params_revision`

The single source of "do parameter curves need to be re-fetched" (trigger of the frontend
`paramsEpoch`).

- **Why separate from `generation`.** `generation` is the *edit* generation and doubles as the
  "is the project dirty" criterion (`commands.rs` compares `generation != applied`). Counting
  host geometry changes in it would mark the project dirty when the host merely moved an item.
  But "params need re-fetch" must include geometry: the raw pitch line (dashed) is assembled
  from the **current clip layout**, so after a layout change it is stale.
- **Why the old implementation was the root cause of symptom one.** The `params_revision` in
  the timeline payload reused `generation`, whose only writer is parameter writes. Stretching an
  item therefore did not advance it, the frontend did not re-fetch, and the dashed line kept the
  old array until the user drew another stroke (which advanced `generation`) and it "suddenly"
  recovered, matching the user's description word for word.
- **Two writers, both advancing only when parameter semantics really change:**
  1. `Self::mark_dirty`: the user writes a curve (same as the old behaviour);
  2. `Self::note_analysis_baseline_published`: a root's baseline really changed (layout change,
     analysis done, cold restore).
- **Why not advance every frame.** With neither changed, polling must not advance it, or the
  parameter editor fetches the same window repeatedly (field reading `ui.fetch.repeat`: the same
  window 6 times per second).

## `EditorSession::clip_pitch_emit_seq`

Monotonic sequence of reference-curve pushes (unique in the session). Plugin pushes and frontend
re-fetches are independent channels, and a late old reply would overwrite the new curve. The
sequence lets the frontend tell "this one is older than what I have", while window comparison
only tells "is this the current geometry".

## `EditorSession::last_revision_report`

Last triple of counters logged; printed only on change (the 20 ms timer would otherwise make 50
lines per second).

## `EditorSession::clip_count`

Clip count of the published timeline, for health probes without taking the `timeline` lock.
The probe runs on the host UI thread while the actor may be running a long task holding the
timeline lock; a query that answers only "how many clips" must not queue behind it. Written
only in `publish_timeline`, `load_capture_timeline` and `ensure_loaded`.

## `EditorSession::ui_index`

Clip index readable from the GUI thread (the lock is held only for one `Arc` swap).

Two host-UI-thread commands need "which clips exist now": `close_track_gaps` (computes
offsets) and `rename_clip_take` (is it the active take). They used to lock `timeline` directly,
which the actor holds during an entire projection. Once the host thread queues behind it,
WebView2 stops pumping messages, while the actor's delivery needs that pump: this was the ABBA
behind the field report "host not responding after import + `plugin_get_apply_state`
timeout".

Why `Mutex<Arc<Vec<..>>>` rather than adding a lock helper to `timeline`: the rule to enforce is
not "take no lock" but **never wait for a long critical section**. The writer builds the index
once per publish and the reader clones one `Arc`; both hold for nanoseconds and never across
`post_message`.

## `EditorSession::host_tracks`

Published snapshot of the host inventory's tracks (key = host track id). Not read straight from
`document.ui_tracks` because that lock is held during an entire inventory projection (see
`present_host_inventory`). Host-UI-thread commands (create / bake / split MIDI item) must ask
"who is the write target of this track"; waiting for that lock on the host thread means waiting
for the actor to finish the projection, whose receipt needs the host to pump messages: the same
field ABBA hang. This is a clone of the same table and readers clone one `Arc`, with the same
discipline as `ui_index`.

## `EditorSession::analysis_abandoned`

Root tracks for which waiting for the original-line analysis was given up (see the cap branch
in `RetryState::classify`). Waiting is right (the original line is a render input) but must be
**bounded**: a stuck analysis task would stop the render forever, and the user would see
neither the result nor progress. After the timeout the root is recorded here and later renders
no longer wait for it; the kernel has a fallback for a missing original line, and degraded
output beats an unsatisfiable wait.

Cleared when the material changes (the moment a reloaded timeline wipes every
`pitch_orig_key`): that is the only semantic point for "re-analyse for new material" and a new
chance worth waiting for.

## `EditorSession::suppress_auto_pitch_write`

Set while the import direction is writing the parameter line; auto write must not trigger then.
Import folds the take pitch into `pitch_edit`; without suppression an auto export would fire
400 ms after the import ends, and its `D_PITCH = 0` would erase the item pitch offset that the
import direction deliberately keeps on the host side (see "each side manages its own" at the
top of `commands.rs`).

## `EditorSession::notified_fingerprint`

Content fingerprint (`hifishifter_kernel::state::timeline_fingerprint`) of the timeline at the
last GUI notification. Each `plugin_host_changed` makes the frontend re-fetch the whole timeline
(1.9 MB measured per message), and several notification sources are "some internal version
number changed", not "the user can see a difference". Once the loop closes (notify -> frontend
re-fetch -> re-fetch pushes upstream -> notify again) it cannot stop: 2-4 whole graphs per second
were measured, the page heap reached over 1 GB and the status bar kept flashing "loading". The
fingerprint changes the question from "who called" to "did the content change".

## `EditorSession::host_midi`

Host MIDI workspace for the non-ARA form (the ARA form does not read it). A plain insert has no
`DocumentSession`, so MIDI targets can only come from the NativeHost UI inventory. It sits on
the session, not the owner: it is a cache of "which MIDI this editor can see", living as long as
the timeline; the owner only provides the host adapter.

## `EditorSession::ui_presentation_version`

Last `DocumentSession::presentation_revision` projected into `self.timeline`. It coexists with
`ui_geometry_version` because they answer different questions: the latter is "did the host
inventory geometry change", this one is "did what the editor should see change". Assembly
publishes, source state changes and fade re-projection after host write-back only advance this
one; looking at geometry alone lets those changes be swallowed by an early return, which the
user sees as "a newly pasted clip waits for host audio forever until the project is reopened".

## `EditorSession::render_error`

Status-bar red text (**short sentence**, at most 120 characters). Written only through
`note_render_error`. The reader is the 4 Hz `plugin_get_apply_state` poll, which logs only on
failure; with three direct assignments the red text sat on screen for 250 ms - 1 s, too short
to read, absent from the log and cleared next round: a "long error that flashes by" is
structural, not the user being slow.

`render_error_code`: the protocol code (`hifishifter_host_link::error_code`, append-only).
`render_error_detail`: the full diagnostic, for the log and tooltip only, never the status bar
main line.

## `EditorSession::rearm_requests`

Cumulative count of `rearm_render` calls (diagnostic / regression reading). `render_requested`
is the actor's *to-do flag* and is cleared once a render has run, so a cross-thread observer
(a regression test) may never see it true. This monotonic count is incremented only in
`rearm_render`, making "did anyone ever request a render" a stable reading.

## `EditorSession::bypass_gate_logged`

Last "bypass gate verdict" written to the log (`0` = never written / `1` = render as usual /
`2` = skip job). Only the verdict is recorded, not the readings: the log answers "why does it
still render while bypassed", visible only at the moment the verdict *changes*. Logging by
change adds a handful of lines to hours of field log; logging by sampling is dozens per second.

## `EditorSession::pending_report_stage`

Reported tier of a continuous `pending` state (0 = none, 1 = 3 s, 2 = 10 s, 3 = 60 s). A tier,
not a boolean: "pending for 3 s" may be a normal round trip while "pending for 60 s" is stuck;
with a boolean the tier that matters most would never be reported.

## `EditorSession::render_started`

Start of the current render round's task (`None` = no task). A leaf lock, not an atomic:
`Instant` does not fit an atomic and wall-clock milliseconds would jitter when the system time
changes. It is written only at task start/end and read in the status readout as an
`Option<Instant>`, never held across any call; the same "leaf" discipline as `apply_cache`.

## `EditorSession::render_progress_bits`

Progress of this render (0..1); `f64::NAN` = no reportable progress. Atomic because the writer
is the DSP thread's progress callback and the reader is the 250 ms poll of the status snapshot;
no lock may sit between them (the callback is on the render hot path). NaN is stored as bits and
`state()` decides whether to turn it into `null`.

## `EditorSession::render_ticket`

Ticket of the render job that is **currently** running (`0` = no job). `submitted` is the ledger
of user edits and advances per stroke, but progress belongs to the *job*. The progress callback
used `submitted != ticket` as "I was superseded", so while the user drew during a render every
callback of the whole job was dropped and the status bar had only "rendering" without a
percentage. With this separate cell, "job still running" and "user edited again" no longer
contaminate each other.

`render_progress_ticket`: which ticket the last value written to `render_progress_bits` belongs
to. A superseded job may still be writing (it does not know it was superseded); without the
ticket its last percentage points would be reported as the current job's progress and the next
job's 0% would be blocked by "must not go backwards": the user sees "always 100%".

`render_progress_tracked`: whether the current job has a **progress source**. It cannot be
derived from "ticket non-zero" because the ticket comes from `submitted`, which may legally be 0
(session just created, no edit yet); treating that as "no job" would drop the first job's
progress for a whole round. Only the ARA background apply job (`start_render`) sets it true, as
it passes the `ProgressCallback` down to `render_with_progress`. Capture's
`capture_prepare_job` takes no progress callback, so its cell is always false and the snapshot
reports `null` ("no progress source") instead of a 0% that never moves.

## `EditorSession::render_stage`

Job stage (encoding of [`Stage`]). See `Stage` for why progress needs a phase.

## `EditorSession::apply_cache`

Leaf cache of the state snapshot: the only read source of `plugin_get_apply_state`.

- **Why it exists.** The GUI thread polls that command every 250 ms, and `state()` takes
  `timeline`, `render_task` and several document-side tables. If the actor holds the `timeline`
  lock in some command while delivering to the WebView, the GUI thread blocks on that lock while
  the actor's delivery needs the GUI thread to pump messages: ABBA. In the field the status bar
  showed a red `BackendInvokeError: Backend invoke failed: plugin:plugin_get_apply_state` while
  the user had done nothing wrong.
- **Why store after computing, not compute on read.** A read-only state command has no business
  contending with edit commands for the timeline lock. The computation stays in the one place
  that already needs it (the actor's `emit_state` at the end of each command) and the GUI does a
  single `Arc` clone.
- **Why it takes no part in lock order.** The writer takes this lock only *after* computing, the
  reader clones one `Arc`; no code takes another lock while holding it and no code takes it while
  holding another: a leaf.

## `EditorSession::host_history`

Whether the host provides the undo stack (`ProjectHistory`) for this document. In host mode
parameter history has **one book**: host stack + `ParamHistory`. `TimelineHistory` serves only
LocalHistory (no host undo stack / Capture); recording parameter steps there too would be the
earlier R2.3 "two books trampling each other". `ExtensionOwner::editor_session` writes it when
it obtains the session, from `project_history_host().is_some()`; Capture is always false.

## `EditorSession::gesture`

The currently open explicit undo group (`begin_undo_group` opens, `end_undo_group` closes). It
is identified state rather than a boolean: the old `suppress_history: AtomicBool` could only say
"currently in a group", so a concurrent second gesture that saw it swallowed its own checkpoint
and two gestures merged into one. The group now holds its own label, and a repeated begin
honestly reports `nested gesture group while one is open`.

## `EditorSession::host_selection`

The host editor-view selection that was **last adopted** (A5), compared against the host's new
selection. `notifySelection` is a *notification*, not a *setter*: the SDK states that a plugin
may change its internal selection at any time with its own UI (`ARAInterface.h:3646-3655`).
Remembering the last adopted one means that when the host repeats the same selection, the
plugin does not steal back the one the user just clicked; only a **new** host selection
overrides.

## `EditorSession::reload_requested`

One-shot "reload the timeline on the next tick" request. In the ARA form host changes are driven
by the document version (`refresh_host`). The Capture form has **no host callback at all**:
recording end, take switch and take clear happen in the view layer (`capture::commands`), and
loading a timeline does file I/O that must not run on that UI thread. So it only sets a flag and
the actor thread loads on its next round.

## `EditorSession::initial_retry_at`

Next retry time after a failed first load (see the slow retry in `refresh_host`).
`refresh_host` used to **return immediately** when `!initialized`, and `initialized` is set only
at the end of a *successful* `ensure_loaded`, so "the first load failed" turned into "this path
never does anything again". Only the UI's `get_timeline_state` kept retrying inside the window;
once the window closed (REAPER destroys the view) nothing drove it any more and the project was
stuck on an unreadable state forever. 1 s: `ensure_loaded` does a real materialize (writes WAV);
for a session without a model, 1 Hz is a safe upper bound and much faster than user perception.

## `EditorSession::drop`

Removes the session's PCM scratch directory. The directory is named by namespace (pid +
sequence), so every host launch gets a new one; without a reclaim point rendering PCM would pile
up on disk without bound. A cleanup failure only logs and does not affect shutdown.

## `FadeReadout`

A value that must outlive the `self.timeline` scope before it is logged: `emit_limited_key` has
a lock of its own, and taking a second lock inside the timeline scope is a pitfall this repo hit
twice (see the module docs of `hifishifter_plugin_core::sync`).

## `ParamHost::write_authority_frames`

Why the fingerprint is recorded after `refresh_display_from_document`: it reads the derived
arrays in `self.timeline`, which the refresh re-assembles from the document authority; recording
earlier would attribute this edit to the **previous** stroke's curve. What is recorded is the
**presentation id**: the window must use the same id as `timeline.clips[].track_id` (`host` is
the bare host id with the namespace stripped, and looking up a root track by it always fails).

## `ParamHost::restore_authority_frames`

- **Push an undo point only when something will change.** The old code called
  `checkpoint_authority_step()` unconditionally, so "nothing erased" (no run in the interval, or
  clamped to 0 frames) still left a step on the undo stack: pressing undo did nothing visible,
  and one extra undo was needed to get back.
- **Drive downstream only when something changed.** With `changed == false`, refreshing the
  display / marking dirty / requesting a render is pure waste: one no-op right click triggered a
  full re-synthesis and an automatic render.

## `ParamHost::publish_timeline`

- **Why before the branch.** This is the **single** unified signal for "the timeline changed":
  all curve writes (`set_param_frames` / restore / `convert_mix_param` / `set_static_param` /
  `stretch_track_linked_params`) and undo/redo reach it. The Capture render version gate is
  based on it, so changes that do not mark dirty are not skipped either.
- **Rebase + replay.** The commit gate returns `Conflict` when "the host moved while I was
  editing". That conflict is **rebasable**: the user's intent is "set these frames of this curve
  to these values", which does not conflict semantically with "the host moved an item" as long
  as the delta lands on **the baseline the editor sees now**. The old implementation wrote that
  conflict into `self.error`, and `prepare_apply` stops at the first error, so one transient
  conflict stalled auto render until the user's next successful operation: the second cause of
  "no sound after editing". Now each replay takes a **fresh baseline** (`refresh_baseline`), at
  most `MAX_EDIT_REPLAYS` times. The replay input is the intent delta, independent of geometry,
  so there is no infinite loop; only "the delta cannot even be expressed" (target track gone)
  exhausts it.
- **A successful commit must re-synthesize.** `publish_timeline` only writes the user's edit
  into the authority and used to **never** request a render. "Edit adopted" and "sound updated"
  were linked only by the coincidence that analysis also changed; with analysis already cached,
  the UI showed applied while the sound stayed on the old version (`pending=false` in the state
  snapshot).
- **Transient conflicts stay out of `self.error`.** That slot is for terminal errors that need
  user action; a transient entry would short-circuit `prepare_apply` forever (see R7). Only the
  render readout is written. The short sentence goes to the UI and the reason to the log /
  `errorDetail`: it is internal diagnostics (substrings and generations) that a user cannot
  read.
- **Why `self.error` is no longer written for other failures.** The same slot being set by one
  "did not land this time" would short-circuit `prepare_apply` permanently (render stalls) and
  make `after_write` report every later **successful** write as a failure; the frontend then
  rolled back a stroke that had taken effect, which the user sees as "the parameter line goes
  back".

## `auto_pitch_write_tests`

Session-level criteria for "auto write take pitch": who was changed, which clip has an envelope
out of sync with the pitch line, and whether the host may be touched while the switch is off.
Getting any of these wrong raises no error: it silently rewrites (or silently stops rewriting)
REAPER data without the user knowing.
