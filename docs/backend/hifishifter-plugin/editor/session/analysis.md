# analysis.rs

Source: `backend/hifishifter-plugin/src/editor/session/analysis.rs`

Analysis-domain commands of `EditorSession`: pitch analysis scheduling and baseline refresh,
syllable analysis commit, parameter authority steps, auto pitch write (write-back to the host
take) and the fade readout. It is a separate file because the handshake between the in-flight
analysis state (pending) and the render gate is the most delicate coordination in the session.
The methods were moved mechanically from the giant `impl` block of `session.rs`; semantics are
unchanged.

## `EditorSession::requires_analysis`

Both conditions must come from the kernel: "this root has not converged" is
`root_pitch_assembly_pending`, "some clip really needs a processor" is
`does_clip_need_processor_render`. They used to be written separately: the kernel analysis gate
ignored hand-drawn curves while this code looked at them, so with `Compose` switched off but a
drawn curve kept, the gate waited for an analysis task that would never be scheduled and
`prepare_apply` returned `"pitch analysis pending"` forever (user report: after switching
synthesis off the lower left kept saying "rendering"). The analysis gate now **covers** the
render gate (see the invariant note on `assembly_gate_open`), so "pending" always means someone
will produce it.

Why `analysis_abandoned` is subtracted: "the gate is waiting" only says there is a *reason* to
wait, not that waiting forever is worthwhile. A stuck analysis task (backend initialization
failed, worker blocked) would stop rendering forever; after the timeout the root is recorded in
`analysis_abandoned` and no longer blocks rendering. Degraded output (the kernel has a defined
fallback for a missing original line) beats an unsatisfiable wait.

## `EditorSession::pending_analysis_roots`

The caller (actor loop) then writes `analysis_abandoned`, while `requires_analysis` reads it
**while holding the timeline lock**. The acquisition order must be the same everywhere
(timeline first, then abandoned), so this computes first and releases the timeline lock before
handing over.

## `EditorSession::complete_cached_analysis`

- **Why the document cannot be fetched up front.** `document()` is only needed by the later step
  "publish the baseline to the document". It used to sit at the very top, so the Capture form
  (**never has a document**) returned at the first step: the `if self.is_capture()` branch below
  was dead code, `pitch_orig_key` was never set, the UI stayed on "analyzing pitch", and after
  60 s `analysis_abandoned` triggered a degraded render.
- **The criterion is the layout key, not "ready".** Readiness is a one-shot state; when the layout
  changes it does not revert, so the baseline would stay on the old layout (after a move the old
  position kept the original curve, the new one had `pitch_orig = 0`, and the renderer judged
  "no source F0" and passed the original sound through).
- **T1 / T7: completion writes only the baseline layer.** The old code wrote `pitch_orig` /
  `pitch_edit` straight into the display timeline and then went through the "user commit" funnel
  back to the document, so "analysis finished" was captured as a user edit (R5) and unedited
  frames were fixed as user input. Now only the baseline is published: display comes from
  synthesis, capture only recognizes edit-domain differences. A Capture session has no host
  document, the display timeline is the authority, and results land there directly; it must never
  take "document baseline + synthesis" (that path needs a host timeline).
- **The layout key moves with the curve** (see `pitch_ledger`): they are an inseparable pair;
  moving only the curve leaves the root stuck in `Stale`.
- **The baseline is published by the analysis assembler, with the layout key.** In the ARA
  document timeline `source_path` is the ARA source persistent id (not a file path) and the
  content cache is keyed by the real file path, so the document side cannot assemble. Only this
  session can (it has real paths from the inventory). Publishing with the layout key lets the
  document's `baseline_for` reuse it when the layout is unchanged and rebuild it when it changed.
- **Key absent means analysis not really done.** Without this gate a track with
  `pitch_analysis_algo = none` would also publish an "all zero but non-empty" baseline, which
  makes the renderer think "this track has parameters to process", take the processor path and
  output silence (observed in a local regression).
- **The layout key must only come from assembly** (`RootBaseline::from_params` carries
  `params.pitch_layout_key`, written only by the assembler). Stamping a key computed from the
  current timeline (`.with_layout(layout)`) is what once turned "the curve is old" into "it is the
  current layout". No key means this round of assembly did not converge (partial hit) and nothing
  is published: an "unknown layout" baseline would only be treated as `Stale` downstream, while
  the next round gives the real one.
- The reference-curve window coverage may only just suffice after the original line updates
  (`build_clip_pitch_curve` depends on the content cache), so that step must follow the
  baseline publish.

## `EditorSession::note_analysis_baseline_published`

Why steady state must be a complete no-op: `complete_cached_analysis` is called repeatedly by
the render entry `prepare_apply` and by `ensure_loaded` in every `get_timeline_state`. The old
code set `changed` whenever *any* root had an analysis key, then unconditionally set
`render_requested` (a self-exciting "render just finished and is queued again" loop: with REAPER
idle the status bar kept flashing "rendering") and unconditionally called
`refresh_display_from_document()` (re-composing the whole workspace view each time, whose derived
readings can jitter and keep advancing the content fingerprint). In steady state
`publish_baseline` returns false and nothing happens. A real new baseline goes through
`refresh_display_from_document` -> `publish_timeline_derived`, which advances the version by
content fingerprint and queues the render: the single place in the whole chain that decides
whether to recompute.

A real baseline change also means parameter semantics changed. It includes layout changes
(stretching / moving / splitting an item) and **layout changes do not advance `generation`**
(that is the edit generation and also answers "is the project dirty"). Without the
`params_revision` bump the frontend would never re-fetch parameters for a pure geometry change
and the raw pitch line (dashed) would stay on the old array (symptom one).

## `EditorSession::emit_fade_readout`

Why line one is needed: when the user says "it flashed once", "we sent a frame of 0" and "the UI
flashed by itself" look identical in the log. This line makes "did this round have geometry at
all" readable and rules out half the hypotheses at a glance. Why two levels: zero coverage is the
**normal** state on ARA-only hosts (no native geometry, none can be projected), and reporting it
as WARN would print a line on every refresh of those hosts. Partial coverage is the signature of
the defect: geometry exists but only part of it is covered.

Why Debug + rate limit rather than a separate switch: this is a one-line trace driven by the
20 ms view timer, which in the repo's four-tier log policy is a High-tier Debug, and the High tier
must also be rate-limited (a single debugging session can burn the entire rotation budget). The
acceptance criterion "dragging for 3 minutes with zero frame of length 0" cannot be judged by eye,
but this readout can: `min_in` / `min_out` not dropping over the whole gesture is equivalent to
"0 was never published".

## `EditorSession::note_pitch_edit`

Why only the due time is pushed back instead of issuing a command here: during an edit
`set_param_frames` writes one stroke per frame (`commitOncePerFrame`). Exporting for each stroke
would leave hundreds of undo points in the host for a 3-second drag, and each stroke also needs a
`SetItemStateChunk` item rebuild (see `host/reaper/write.rs`). Writing only after
[`AUTO_PITCH_WRITE_QUIET`] of silence gives "one gesture = one host write".

Why it returns immediately while the switch is off: work accumulated while it is off would be
written the moment the user turns it on, although the user did not agree to that when the edits
happened (same criterion as "auto import of added clips").

## `EditorSession::auto_pitch_write_wait`

The heartbeat must know it: after a command the loop uses `deadline` to decide how long to sleep,
which may be a render retry several seconds away; without clamping, the auto write of an edit
would be dragged past it.

## `EditorSession::clear_auto_pitch_write`

Why `written` is untouched: it records "what the host holds now". Clearing it would make the next
time the switch is turned on treat all clips as "never written" and the first edit would rewrite
the whole project, exactly what this feature must avoid.

## `EditorSession::service_auto_pitch_write`

Why it hangs on the actor heartbeat: it is the only periodic point that is neither window
dependent nor on the audio thread, and doing the work here is naturally serial with all parameter
writes, so no extra concurrency control is needed. With an empty backlog it pays one lock.

The four criteria, in order of reason: 1. switch off -> clear pending work (no residue while off);
2. nothing pending / quiet window not reached -> return; 3. host does not support take envelopes
(capability bit) -> clear; 4. fingerprint equal to the last written one -> the clip does not even
enter the batch (the host chunk is not read).

- **Two batches are merged.** What was left from the previous round (`deferred`) and the windows
  accumulated this round are both pending; sending only the first would silently drop the edits in
  the window (they would never be scanned again before the next edit).
- **Per-round cap.** Pasting hundreds of clips and reading each host chunk would block the actor
  for hundreds of milliseconds; the rest goes to the next round (the backlog shrinks every round,
  so it converges).
- **On failure give up this round.** The backlog was already taken above; re-queuing the failed
  batch would make the actor retry a certain failure every 100 ms. The next pitch edit re-arms; that
  is the only self-healing path.
- **Record only what was really converted.** Clips that were not converted (no unique take /
  envelope not computable / would delete an existing envelope / take has its own `D_PITCH`) are
  left for retry on the next edit; recording them would mean giving up on them permanently.
- **Leave a gap before the next slice** so render and GUI commands can interleave.
- `envelope_only` counts the clips where only the envelope changed without rebuilding the item: it
  is direct evidence for WP-40 (no `UpdateItem` was called for them).

## `EditorSession::auto_pitch_write_candidates`

Why the fingerprints are computed inside the timeline lock but commands are issued outside it:
the fingerprint is pure computation (read curve, compute offsets, simplify breakpoints), while
commands touch the host (read chunk / write chunk / `UpdateItemInProject`), which must never be
done holding the lock. Self-limiting: deleted clips must not pile up in the table; when undo
revives one, redoing it as "never written" is **correct**, since that envelope really disagrees
with the pitch line now. In undo/redo sweeps only clips we have written are involved (clips never
written have no answer for "what it should be").

## `EditorSession::begin_syllable_analysis_batch`

Why authorization must be decided here: workers cannot access `reverse_paths` /
`display_waveforms`; the path they get must already have passed `check_source` before leaving the
actor. Even if the authorization table changes later, the commit gate re-checks Clip/Take/source
identity. Each clip freezes its own Take / source window snapshot; order is guaranteed by slots
and the commit still goes through the identity gate one by one.

Inside the waiter logic: syllable analysis really reads that PCM, so "not yet authorized" cannot
mean "wait a bit" here (the worker will decode the file as soon as it gets the path), only `Ready`
passes. A single request may hang on an in-flight task of the same source, while a batch request
must own its commit gate, otherwise it would receive a "single Clip" shaped receipt while the
frontend waits for the whole results array. When the source changed while an old snapshot is in
flight (or a batch took over), replying with an error only would leave the frontend waiting
forever for a new result: the old in-flight record is removed first (its commit becomes void
because identity no longer matches) and a request is re-frozen for the current source, so the last
request wins. Computation needs only the clip's geometry and source, not the whole track table.

## `EditorSession::fail_pending_syllable_analyses`

Needed because when the session closes, the document is destroyed or the source authorization is
revoked, the slow lane may need tens of seconds to finish while the frontend promise cannot wait.
The terminal receipt also makes the UI stop auto-retrying. A batch request registers one waiter on
each clip's flight, and the terminal reply may only be sent once.

## `EditorSession::commit_syllable_analysis_batch` / `settle_syllable_flight`

One Clip/Take may have several waiters (reopened panel / retried command), but every request must
get exactly one terminal reply; waiters superseded by a later snapshot get "superseded" separately
(only once for a batch). The new request's waiter stays in the active flight, so only the
replaced batch is answered, so that one id never receives two terminal replies. A stale identity is
not "backend temporarily busy": the result was rejected by the current Clip/Take. It is marked
`terminal` so the frontend stops retrying, while the message keeps its diagnosable detail. The
commit does not enter the user-curve undo stack: analysis is a recomputable cache, not an edit.

## `EditorSession::commit_syllable_value`

An empty algorithm name / invalid version must not enter the project: it would keep `is_current`
false forever, the frontend would see "not analyzed" again and form a loop of repeated analysis.
The worker is pure computation, so a bad result should be dropped at the commit gate. When analysis
detects no voiced span, the existing cache is kept (the frontend falls back to the whole clip as
"no interval"); old results are not cleared so that one missing FCPE run cannot wipe saved blocks.

## `EditorSession::analysis_timeline`

The only difference to `session.timeline` is that only clips claimed by this instance are kept.

- **Why `compose_enabled` is no longer forced.** The code used to force
  `compose_enabled = true` on roots carrying hand-drawn curves so "turning off Compose still
  produces the original line". But `build_root_pitch_key` includes `compose_enabled` in the cache
  key, so analysis produced a compose=true key while the session timeline computed a compose=false
  one; they differed, `pitch_orig_key` was cleared again and again, and the render gate was
  `pending` forever (user report: after turning synthesis off the lower left kept saying
  "rendering"). The rule "hand-drawn curves also need the original line" now lives in the **kernel
  gate** (`pitch_analysis::analysis::assembly_gate_open`), both views use one fact and compute the
  same key, so the bypass that caused key drift is gone.
- **No filter by `clip_ids`; that filter was half of the self-exciting render.** The old code kept
  only clips "claimed by some region" (`clip_ids` maps region key to clip id). But `self.timeline`
  itself is **this instance's projection**: produced by the assembler, one clip per item, and items
  that cannot be claimed by a region are in it too (as a sourceless placeholder). The two
  projections then had different clip counts (field: display 52 / analysis 50) and
  `build_root_pitch_key` hashes sourceless placeholders as well, so the two keys were permanently
  different, the same `pitch_orig_key` slot was written by two projections in turn, every parameter
  fetch mismatched, and every mismatch re-assembled the whole track and queued a render. Now both
  projections consume the **same set** ("which clips take part in analysis" is defined in one place,
  the kernel's `pitch_source_projection`, where sourceless placeholders are excluded), so the keys
  are structurally equal, not "equal this time".
- **Reversed clips take part again.** Analysis reads the **forward full source** (the cache key has
  source path + file signature + frame period, not the consuming window); reversal only happens at
  **assembly** (`pitch_analysis/schedule.rs` and `pitch_editing.rs` flip curves when writing them to
  timeline frames). So letting reversed clips into analysis is safe: it reads the same forward
  cache and only mirrors the window. They were once excluded because reversed clips were isolated
  (no source to analyze); they are now materialized as usual (`ReversePolicy::Materialize`), and
  excluding them would give them an all-zero f0, leaving only breath.

## `EditorSession::emit_clip_pitch_data_if_changed`

- **Why push actively.** The plugin used to **never send** `clip_pitch_data` (only the App side
  pushed in the whole repo), so the frontend reference line depended on re-fetching, whose
  criterion is "this clip has no curve at all": once a curve **belonging to old geometry** exists it
  is never fetched again, so after one move the line disappeared permanently. App and plugin must
  behave identically here and the criterion must have one copy (`clip_pitch_data_needs_emit`).
- **Why one event for everything.** Moving 52 clips is one user action. 52 events would make the
  frontend re-render 52 times and the IPC run 52 times; one event saves both and also makes "what
  did this move change" one readable fact in the log.
- **Why the identity `(geometry_key, emit_seq)` shares one sequence space with pushes.** Fetch
  (`get_clip_pitch_data`) and push (`clip_pitch_data` event) are two channels of the same data and
  the frontend version guard only knows `emit_seq`. The fetch payload used to carry **neither** of
  these fields, so (a) a late fetch could unconditionally overwrite the freshly pushed curve (the
  guard was ineffective), and (b) the overwrite wrote `geometry_key` / `emit_seq` as `undefined`,
  disabling the **next** comparison as well; "the reference line does not update after moving /
  stretching a clip" has exactly this shape.
- **Rule.** Geometry and content unchanged: reuse the last emitted identity (two lookups, zero
  allocation); changed: take a new sequence and record it. So a fetch **always** returns the
  current generation, and "this generation was already sent" is recorded in `emitted_clip_pitch` as
  well: the next push will not send the same one again.
- The three counters say everything about "one row per clip": `built` curves really built and sent,
  `unchanged` geometry and content unchanged (identity reused), `missed` content cache not ready,
  retried next round. Per-clip details are in the `build_clip_pitch_curve` trace.

## `plan_clip_pitch_emit`

Pure so both criteria can be asserted value by value without a real `EditorSession`. The two
independent criteria on this chain would each make a reference line disappear permanently:
(1) **a cache miss does not count as sent**: `build_clip_pitch_curve` returns `None` when the
content cache misses (analysis not finished); the old code unconditionally recorded the
fingerprint as sent, so when the cache became available this round was skipped and the reference
line stayed blank forever (field: all 54 clips). (2) **Identity advances only for curves really
built**: on a miss `next` is **not** written back, so the next event retries.

## `EditorSession::schedule_analysis`

Content generation is no longer decided here (see `crate::state::ClipContentIdentity`): the
generation is written into the content identity by the **publisher** (`content_version` of the ARA
model, the fingerprint table of Capture) and published together with assembly / loading. The old
code looked up the corresponding PCM in `edit_sources` through `clip.source_path` to derive a
generation, but this timeline's `source_path` is already the path of the **materialized analysis
copy**, which can never be found, so the whole block never took effect; keeping it would only
become a "second generation source" fighting with the publisher's value. Content changed means
identity changed means content key changed, and the cache naturally misses and re-analyzes; no
second criterion is needed.

## `EditorSession::analysis_in_flight`

Separates "analysis in flight (just wait)" from "the original line will never be produced
(waiting is pointless)". Time alone would misjudge the **normal** slow analysis of minutes of
material as not converging; this boolean alone would misjudge the instant "the worker just ended
but the result is still in the channel" as dead. Only the combination neither gives up too early
nor spins forever.

## `EditorSession::refresh_analysis`

"Needs re-assembly" is no longer expressed by the content key (see `OriginalPitchState`): the
content key only answers "does the curve in hand describe this content". When one clip's analysis
has just returned, what is needed is **re-assembly** (the layout key), not putting the whole root
line back to "unassembled", which would make the render gate wait for a whole round of analysis
for a purely incremental update. Curve kept and only the layout key dropped gives the derived
state `Stale`; never assembled successfully keeps the content key empty, `Absent`, and the gate
waits as usual.

## `EditorSession::restore_plugin_clip_state`

One entry because both must be re-seeded after **every** timeline rebuild, and a rebuild has three
paths (first load, late audio, inventory geometry refresh). Writing them separately is guaranteed
to miss one; the miss for the MIDI role was exactly "convert a MIDI Take into a pitch reference
block, and after refresh it becomes a MIDI Take again".

## `EditorSession::reassemble_pitch_after_geometry`

Why it is needed: re-assembly used to be driven only by `get_param_frames` (frontend polling).
With the parameter panel closed, moving / stretching an item did not update the original line: the
user saw "the line does not move" while the reference F0 used for rendering also stayed on the old
layout. A geometry transaction is the only producer of the fact "layout changed", so assembly must
hang after it, not after "someone reads parameters". Why per root through
`refresh_analysis_baseline_for_root`: it already does three things (map the host root back to this
session's namespace, call the assembler, publish the result as the document baseline); writing
another copy would be a second semantics. Reading scale: a normal round takes tens of microseconds
to a few milliseconds; over 8 ms means the root is big or the cache mostly missed, which is
precisely what the next "moving an item stutters" report needs explained.

## `EditorSession::refresh_analysis_baseline_for_root`

Analysis is cached per source file; move / split / trim only change layout, so only a synchronous
assembly is done here and F0 is not re-run. The baseline is published only when the assembly result
changes (which does not trigger capture).

- **Record "this root's identity" first, compare after the run.** The three keys are the whole
  identity of the baseline (the curve is a pure function of them). The fetch path comes here every
  time, and the step below **clones the whole** `TrackParamsState` (including full-length curves)
  for `publish_baseline` to compare frame by frame; in steady state that is pure waste proportional
  to project length. If the keys are unchanged, return immediately.
- **Both conditions are needed to skip.** The baseline in the timeline is unchanged **and** the
  document already holds this one. Comparing only the first goes wrong on the first frame of a cold
  restore: the timeline keys are already right but the document's baseline table is still empty;
  skipping this time would keep `baseline_is_ready` false forever and the UI would stay on
  "analysis not complete".
- **What is published is "analysis original line + layout key", not the display array.**
  `params.pitch_orig` is assembled by the assembler from the content cache (independent of user
  edits); `pitch_edit` takes no part (`from_params` does not read it). The layout key is no longer
  stamped here: the previous code used `.with_layout(layout)` where `layout` was **computed from the
  current timeline**, which wrote "the curve was assembled for the old layout" as "it is the
  current layout"; the document's `baseline_for` then considered it ready and re-assembly was
  short-circuited forever. The key now has a single source: the one the assembler wrote into
  `params.pitch_layout_key`, carried unchanged by `from_params`.

## `EditorSession::note_authority_step`

Host mode: `TimelineHistory` does not take part (position is always 0, local snapshots are
useless); only `ParamHistory` is updated.
