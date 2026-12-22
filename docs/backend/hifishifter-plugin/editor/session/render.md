# render.rs

Source: `backend/hifishifter-plugin/src/editor/session/render.rs`

Render-domain commands of `EditorSession`: background render start / cancel / completion, retry budget and
backoff, workspace edit commit (apply), progress and error readouts. Rendering is the heaviest asynchronous
domain of the session (the budget constants and backoff policy are at the top of `session.rs`,
`RENDER_RETRY_*`). The methods were moved mechanically from the giant `impl` block of `session.rs`; semantics
are unchanged.

## `RenderReadout`

One struct instead of five getters: the five values must come from the **same instant**. Read separately,
"the task has ended" and "progress is still last round's" are each sampled once and the assembled status chip
would say "rendering 100%". With a single struct the reader can only get one self-consistent reading.
`serviceable` is carried because two of the four `audible_state` tiers (`preparing` and `stale`) are decided by
it, and the polled snapshot must recompute `audible_state` (see `apply_state`): a single synthesized boolean
would force that side to guess or ask again. `audible_stale` is kept apart from `visible` because the latter
answers "is the background busy" while the user asks "is what I hear old"; a refresh with an old snapshot that
is still servable changes nothing audible, and showing it as "rendering" is exactly the noise this design
removes.

## `EditorSession::render_timeline`

The UI `source_path` is this session's private analysis copy path (the waveform reads it from disk) while
`RenderInput.sources` is indexed by **source id**; without this step rendering fails with "material not found".
Parameter curves are unaffected: they are the timeline itself.

## `EditorSession::rearm_render`

Why not [`Self::wake_for_source`] alone: that only makes the actor go back and retry **loading**; what really
queues the render is `render_requested`. Missing either one leaves half of the cases ineffective, so one call
combines them (written separately someone would always write only one). Who needs it: when the host restores
this FX from "bypass" to "active": during bypass `prepare_apply` returns directly (see the gate there), so the
edits made then were never rendered. Invalidating the render input alone is not enough: it only affects "the
next audio fetch", which is host driven, and if the user touches nothing after un-bypass there will never be new
audio.

## `EditorSession::rearm_requests`

A count rather than reading `render_requested`: that flag is the actor's **to-do bit**, cleared as soon as the
render finishes, so an observer on another thread may never see it true. A monotonic count makes "someone
requested a render" a stable reading; the regression test (the inventory-refresh case in `render::extension`)
pins exactly this.

## `EditorSession::request_reload`

`submitted` / `processed` are the ledger of **user edits**: `processed` is only paid when `Job::Request` arrives
with `mutates_audio` true (`session/actor.rs`), while a reload produces neither a `Job::Request` nor is it in
`mutates_audio` (`commands.rs:11-31`). Advancing it would make `processed < submitted` always true, the actor
spin every 1 ms, `start_render` never reached, not one synthesis queued, and the user would only ever hear the
pass-through (user report). Reload immediacy is instead guaranteed by a **dedicated wake** that only returns the
actor to the loop top and uses no ticket. If the bounded (32) queue is full, `try_send` failing does not matter:
`reload_requested` is already set and the actor consumes it in its idle 100 ms poll at the latest.

## `EditorSession::complete_render`

The readings must be closed as soon as the task leaves the container (see [`Self::render_visible`]): the state
snapshot and `state()` read "is this round still alive", and clearing late lets an already finished round keep
occupying the status bar (while the next round often starts within the same millisecond). After the task ends
the readout must return to "no progress", otherwise before the next render begins the snapshot would show last
round's 100% as "rendering 100%". The order matters: first zero the ticket, so a still-running progress callback
sees "this ticket is not the current job" and stops, and nobody can write 1.0 back afterwards (the second source
of "always 100%").

## `EditorSession::submit_workspace_edit`

Pulled out of `publish_timeline` because a replay needs to "submit the same user intent several times" and each
submission must use **that time's** baseline and generation; as one function the replay loop is left with one
thing: "take a fresh baseline, submit again".

No baseline has only one possible cause: the session never read the workspace (window just created, first frame
not there yet). That is not a "conflict" but an actionable sentence: reopen the window. Write as a pair: what
`accept` returns is the next baseline of "the view the editor shows now"; without storing it the next commit's
baseline lags a generation (the old implementation pushed the pointer away from the cache exactly here).

## `EditorSession::refresh_baseline`

It must be re-taken rather than reused: `capture_changes` only records the **difference** between `client` and
the baseline. Replaying with an expired baseline would write geometry changes back into the source curve (as
"the user changed the parameter"), flattening it.

## `EditorSession::prepare_apply`

- **R7: only **terminal** errors short-circuit auto render.** A transient conflict (`Conflict: ...`) means "the
  host moved within the commit window" and is bound to converge, while `self.error` is only cleared on "commit
  succeeded" or a successful `ensure_loaded`. So **one** conflict could leave audio on the old version until the
  user did another operation that succeeded (the user's "no sound after editing"). Now transient conflicts go to
  `render_error` (a readout) only and do not block rendering: the old snapshot can still be served and the replay
  (see `publish_timeline`) will make up the edit.
- **The ticket no longer comes from here:** the render entry (`apply_workspace_edits_with_progress`) takes it
  itself. The meaning of `loaded` is "the ticket of the editor's last workspace read"; using it as the render
  guard would mean "every stroke the user draws makes the next render necessarily Conflict".
- **The bypass gate must be here, not only in `prepare()`.** `ExtensionOwner::prepare()` blocks **real-time
  preparation** (the snapshot the host needs while playing), but what runs "after a user edit settles" is the
  **background apply job**: `publish_timeline -> start_render -> prepare_apply ->
  apply_workspace_edits_with_progress -> render_with_progress -> mix_interleaved`. This chain has **no**
  `prepare()` at all. Putting the gate only there means "after bypassing the FX, an edit still renders a whole
  neural synthesis", precisely the shape of the user report. Skip only on a **definite** bypass: `Unknown` always
  renders as usual, because that covers every non-REAPER host and every case with no readout, and skipping would
  silence them.
- **It must settle**, otherwise `pending` stays true: `generation != applied` would make the status bar show
  "applying" forever although this round deliberately did nothing. Why `applied = generation` is honest: while
  bypassed the host does not read our output and the old snapshot stays servable; on un-bypass
  `sample_host_bypass` re-queues the ticket (see `rearm_render`), so this is not "pretending to succeed".
- **Why after the bypass gate:** "whether to work" must precede "can it start": when bypassed the host will not
  fetch output, and whether analysis has converged does not influence this round's verdict. Reversed, an
  unconverged analysis would keep the bypass gate from ever being reached and the status bar would say
  "analyzing" forever.

## `EditorSession::log_bypass_gate`

Why a dedicated log is worth it: the user report is "bypassed but still rendering", while the field log only
shows `writer N host bypass: active -> bypassed` (one instance's reading changed), not the **gate's** verdict,
who voted and who did not. The three are three different faults: no `bypassed` in the vote table means no
instance was sampled (the sampling channel is broken); someone voting `active` means that track really is still
sounding (skipping was never right); votes expired (age > 5 s) means sampling cannot keep up and the reading is
void (back to "render as usual"). Without this line the three causes look identical in the log (same rate-limit
key, equally silent). Why dedupe by "verdict changed": every user edit goes through here; per sample that would
be dozens of lines per second, and "did the gate change" is the question. It confirms with the return value of
`emit_limited_key` that the line was **really written** before accounting: a time swallowed by rate limiting must
not count as "already reported". Why not list every writer: with 53 instances that was a ~1 KB line, while it
only needs to answer three things (anyone voted / anyone explicitly says "still sounding" / votes expired); three
counts are enough plus the **first** writer that says `active`, the one instance that really is still sounding;
the name carries no other information.

## `EditorSession::start_render`

- **Job start writes ticket, stage and progress completely, in order:** ticket first, then 0%, otherwise a reader
  may see "last round's 100% + this round's ticket". This round has a progress source, recorded apart from the
  ticket (the ticket may legally be 0 because the user has not edited yet).
- **Why the callback no longer looks at `submitted`:** `submitted` is the ledger of user edits, advancing one
  step per stroke, while the question here is "is **my ticket** still the current job". The old criterion mixed
  the two, so while the user drew during a render **all** callbacks of the whole job were dropped and the status
  bar had only "rendering" with no percentage at all (user report).
- **The stage is read from the progress value itself.** `MixdownProgress::finish()` emits `1.0`, and after that
  comes publishing (`publish_shared` + `record_prepared`). So `1.0` is exactly the boundary "mix done, job not
  over", and no extra stage channel is needed, hence no "two channels telling two stories". In a multi-owner job
  the 1.0 of intermediate owners is folded into `(i+1)/n < 1` on aggregation; only the last one really crosses.
- **Snapshot and events share one source:** progress events can be lost (`try_send`) and the snapshot re-reads
  every 250 ms, so "events lost, percentage never visible" is no longer possible.
- **Announce only "visible" jobs** (see `RENDER_VISIBLE_AFTER_MS`): a ten-millisecond empty round also takes the
  path before this callback, and as soon as it announces `active:true` it is necessarily followed by
  `active:false`, so the chip flashes. The snapshot's progress value is always written; events only animate an
  already lit chip.
- **`pass` is the job ticket:** the frontend uses it to decide "this is a new job" and zero the previous round's
  high-water mark. Without it a cancelled job's 60% would block the next job's 0-59%, and the user would see "stuck
  at some percentage" or "always 100%". **Why the announce is not here:** the task has just been built and most
  rounds return `Nothing` within tens of milliseconds, so the announce is left to the actor's
  `announce_visible_render`, which sends once after the task has really outlived the threshold.

## `EditorSession::start_capture_render`

Why parameters take effect here: the Capture timeline **is** the parameter authority (no host rebuilds it), so
`RenderInput.timeline` carries `params_by_root_track`, and when `clip_parameters` is empty the kernel synthesizes
directly from the timeline (see the first branch of `render/input.rs::mix_interleaved`). ARA needs the parameter
atlas (`atlas.project_local`) because its timeline is rebuilt by the host every time and clip identity is derived
from the region key; Capture has no such problem. Why the ticket is re-checked: if the user changes parameters
during rendering this result is void; same semantics as the tail re-check of ARA's
`apply_workspace_edits_with_progress`.

- **Idle rounds are settled at the door instead of letting them run empty.** The sources of render requests (the
  audio-thread latch, reload flag) only know "ask once"; when the publisher already holds the finished product of
  the current version, running would send one `active:true` and straight `active:false` and the lower-left
  "rendering" flashes (measured in ACID Pro: one round every 100 ms when the playhead is outside the material).
  Same settlement as the bypass gate of the ARA `prepare_apply`: honestly record "this generation is applied",
  occupy no `render_task`, do not flash the status bar. **Why before `requires_analysis`:** whether analysis has
  converged only affects "can it start" while "should it start" comes first; when the snapshot is already the
  current version, waiting for analysis to converge and then running empty is pure waste; with a real new edit the
  version gate will not pass anyway.
- **No progress source for Capture this round:** `capture_prepare_job` accepts no progress callback, so the
  snapshot must report `null` ("no progress to report") rather than a 0% that never moves.

## `EditorSession::render_visible_for`

It returns a duration rather than a boolean because the announce log must be able to answer "how long did it live
before being seen", and that number is the only criterion for "should it light up"; two separate reads would take
the same leaf lock twice and allow a flip to slip in between "just crossed the threshold" and "already a long
time".

## `EditorSession::empty_round_retry`

Wrapped once more on the session because the criterion lives on the document (the owner of the empty-round
count) while the caller is the actor, which only holds the session. Without a document (Capture) the session's
own retry cadence is the answer.

## `EditorSession::note_render_finished`

Why a line is logged here: the user's original wording is "the chip flashed once", which has two completely
different causes: a really visible round (it should light up and the user sees normal work), or a round so short
it should have been blocked by the threshold (a defect). Only "if lit, log one line when it goes out" tells them
apart: one line for lit and one for out, and the duration between them is the answer. Rounds that never lit write
**no line at all**.

## `EditorSession::announce_visible_render`

Why the actor announces: the render entry has just built the task and most rounds return `Nothing` within tens of
milliseconds (the empty model while the host drags a clip). Announcing at the entry sends a pair of
`active:true` / `active:false` for every empty round and the chip flickers. The actor wakes every round
(<= 100 ms) and only tasks that really outlived `RENDER_VISIBLE_AFTER_MS` deserve this one event. The "lit" line
pairs with the "out" line of `note_render_finished`, and the duration between is how long the chip stayed on
screen, so "flashed once" (tens of milliseconds) and "rendered for three seconds" are told apart at a glance.

## `EditorSession::visible_render_progress`

It is a method because it is the **only** criterion of the status-bar percentage, and the three criteria each
correspond to a real fault. Written as an inline expression the tests could only restate the same logic, which
would test a copy. The criteria: `render_ticket != 0` (Capture rendering has no progress callback, the ticket is
always 0, so report `null` ("no progress source") rather than a 0% that never moves); `render_progress_ticket ==
render_ticket` (a superseded job may still be writing and its reading must not pose as the current job's);
`stage == Synthesizing` (between the mix finishing (`emit(1.0)`) and the snapshot being published there is still a
gap, and reporting a percentage in it is "rendering 100%").

## `EditorSession::note_render_error`

Why there must be only one entry: this red text flashing past is structural: its reader is the 4 Hz
`plugin_get_apply_state`, and that poll writes no log. As long as a second direct assignment exists, newly added
logging is bypassed and the field only gets "there was something red and I could not read it". Why dedupe: the same
short sentence is written four times per second (every retry round writes once); the log dedupes by "the short
sentence changed", so "flashed once" leaves one line and "always wrong" also leaves just one. Why `gen` / `ticket`
/ `rendering` are logged: the log's only purpose is to let the next field investigation answer "which generation
was rendering at that moment, was it running, where was the user"; text alone repeats "knew there was an error but
not why".

## `EditorSession::clear_render_error`

Closed as one point too: the three fields are cleared together, nobody may clear only half.
