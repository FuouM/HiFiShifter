# actor.rs

Source: `backend/hifishifter-plugin/src/editor/session/actor.rs`

The actor lifecycle and command loop of `EditorSession`: construction (ARA and Capture forms),
mailbox enqueue and budgeted flush, the `run` main loop, view revocation and session close. The
session actor used to share one 11.6k-line file with rendering, analysis and host write-back;
this file only holds the actor itself (who is alive, how the queue drains, how the thread
exits). Domain commands live in `render.rs`, `analysis.rs`, `host.rs`, `import.rs` and
`publish.rs`. The methods were moved mechanically from the giant `impl` block of `session.rs`,
so session semantics are unchanged.

## `EditorSession::new_capture`

The Capture form may have no document because everything in it was recorded by the plugin
itself: no host geometry, no host undo stack, and parameters are the authority. The document's
only role is "where does the timeline come from", which `SessionBacking` answers.

## `EditorSession::new_with`

- **No temp sweep at construction.** `remove_dir_all` can take seconds on Windows; this runs on
  the host UI thread while its ARA call site still holds `DocumentSession::transaction`. The
  sweep runs in slices on the actor's idle tick (`temp_sweep::sweep_step`).
- **Seeding grid, scale and notes.** The grid is a HiFiShifter-own edit setting (the host has no
  such concept) kept in the process-wide `settings_store`; `ProjectState::default()` carries only
  factory values, so without seeding the user's grid would reset on a project change or restart.
  Settings belong to the user, not to a project. The musical scale is seeded for the same reason
  (render cache keys and degree rendering are anchored to it). The notebook text is stored in
  the plugin's own data directory (`editor/notebook.rs`) because the plugin has no project file;
  without seeding `get_project_meta` would report empty notes although the disk has content.
- **PCM scratch** also lives outside `%TEMP%`: disk cleanup deleting these files mid-session
  would fail a running render.
- **Publish once at creation.** The first status-bar poll may precede any command; an empty
  cache would answer `busy` (correct but needless), while this is the real initial reading.

## `EditorSession::host_track_id`

Called on the host UI thread (MIDI create / import) while the actor holds `timeline` for a whole
projection; waiting on it there is "host not responding". The published snapshot is produced by
the inventory projection and reading it clones one `Arc`.

## `EditorSession::timeline_revision`

The version gate of Capture rendering. It is closer to "did what the render reads change" than
`generation`: every path that changes the timeline advances it, including those that do not mark
dirty (see the field note in `session.md`). `generation` is no longer exposed; it stays in the
`pending`/`applied` progress readings, which ask "was the edit applied".

## `EditorSession::log_revision_bumps`

B4 attribution in one line. `dirty` = user/command edits, `analysis` = original-line completion,
`publish` = all publishes (including analysis). Healthy: none of the three grows during
playback; while the user draws, `dirty` and `publish` grow together and `analysis` does not. If
`analysis` and `publish` grow during playback with no user action, an internal path is advancing
the version each round, which becomes periodic re-rendering through the version gate.

## `EditorSession::wake_for_source`

Called by the view-layer `capture_*` commands after recording ends / take switch / clear. The
load reads the capture store and materializes analysis copies (file I/O), which must not run on
that UI thread.

## `EditorSession::enqueue`

- **Why slow commands are not on this FIFO.** They run for tens of seconds and the queue is
  consumed by a single thread: every later edit, every poll and the host-save flush would expire
  (the user sees a string of `editor request N expired without a reply`). Slow commands go to
  `slow_lane`; the receipt still goes through `UiSink`, isomorphic to the path at the end of
  this function.
- **Why Capture may have no document.** In the ARA form the route lease answers "does this view
  belong to this document" (`EditorLink::authorize` finally compares document identity). Capture
  has no document; view ownership is decided by the `EditorLink` owner, and that was already
  verified once when the `webview` link was built.

## `EditorSession::flush` / `flush_with_budget`

- **A timeout returns `Err`, not a silent `Ok`.** "flush succeeded" is a precondition of the
  caller: `encode_state` relies on queued edits having landed in the timeline, and the
  undo/restore tests rely on it too. Swallowing the timeout would let the caller continue on an
  undrained state, which is far worse than a diagnosable failure. The cap was reduced from 30 s
  to 10 s: still enough to drain a normal backlog, without freezing the host UI thread until the
  user thinks the program died.
- **Why `#[cfg(test)]`.** Production paths always pass an explicit budget (host save thread and
  undo wrap-up have their own limits), so the default-budget wrapper is only used by tests;
  leaving it in the lib would keep `dead_code` firing on test-support code.
- **Why `try_send`.** The queue is a bounded (32) synchronous channel; `send` blocks when full,
  and the caller is the host save thread. If nothing can be queued within the save budget, return
  "not drained" at once so the caller continues with the last committed state instead of freezing
  the host UI.

## `EditorSession::close`

The "is this round alive" criterion is `render_started`, which must agree with `render_task`.
The task is taken and joined here; a stale start time would leave any snapshot reader (the
250 ms poll may still run while the window closes) with a permanently lit "rendering". The MIDI
clipboard used to grow without bound (every "read MIDI clipboard" appended bytes) and was not
even cleared on close. The host-track snapshot is a copy of `ui_tracks`, which document close
clears first; not clearing it would let someone read tracks that no longer exist.

## `EditorSession::run`

- **Retry budget.** `submitted` is the authoritative signal of "the user did something"
  (`enqueue` bumps it for `mutates_audio` commands), so it is the reset key: the cap only stops
  idle spinning when nobody operates, not normal retries.
- **Render announce.** Render entry only builds the task and does not announce; a round that
  outlived the threshold gets `active:true` here, at the loop top, so there is at most one idle
  cycle (<= 100 ms) between "task start" and "announce".
- **Bypass heartbeat.** Two of the three sampling points cover only *visible* instances (view
  timer needs an open window, model settle needs a host model change), while REAPER's playback
  instances have neither. After the user bypasses, the cache could stay at "active at the last
  sample" while the render gate uses it as its criterion: "bypassed but still rendering". The
  actor supplies a window-independent cadence (one instance per round).
- **Capture maintenance on the actor.** Spare-buffer refill is periodic and must finish before
  the audio thread takes a spare buffer. It used to hang on the WebView 20 ms timer, so closing
  the plugin window stopped recording (2 spares x 8 s = 24 s until `NoSpare`). The actor is
  created by the session regardless of the window; idle it ticks every 100 ms, two orders of
  magnitude of margin against an 8 s spare. Auto promote is also here: capture can stop **by
  itself** (cap reached, spares exhausted, sample rate change) with no user action; without it a
  finished segment would stay inside the capture ("not recorded yet" on screen, material in
  memory) and the next `start()` would overwrite it: "auto stop at the limit" became "drop at
  the limit".
- **Raw tape sync.** It used to publish only on user actions (`capture_stop` / clear / delete take
  all go through `request_capture_reload`). A take has a second source: the host reopening the
  project restores from the component-state manifest (`restore_manifest`), with no user action;
  then there was no raw tape at all, output arbitration fell to "pass the host sound through" and
  the user always heard the dry signal although material was on the timeline (user report).
- **Scheduling synthesis here.** The audio thread, on seeing "material present but the result is
  not the current generation", only sets an atomic (`render_wanted` in
  `ExtensionOwner::capture_stage`). Synthesis itself is the actor's render task, which has
  in-flight checks, cancel and the retry budget. Synthesis used to be triggered only by user
  actions, so one ticket accident could stall it forever while the UI showed material ready
  (user report: "always pass-through").
- **No "window re-queue" for Capture.** Window rendering (`RenderInput.window`) is an
  ARA-document capability (`document.rs::plan_render_window`); Capture's render input is always
  the whole take (`capture_render_input` fixes `window: None`) and output is independent of the
  playhead. A re-queue signal ported from window rendering once treated "playhead outside the
  covered range / last quarter" as a reason; with project zero + take at 33 s (measured in ACID
  Pro) it was true every tick, so an empty render every 100 ms made the status bar flash
  "rendering". The right fate of a stale signal is deletion; staleness is handled by the audio
  thread's `render_wanted` latch and the version gate (`capture_prepare_job_inner`).
- **Why these readouts hang here.** `[capture] pass` / `clock` / `ctx` were driven only by
  `ExtensionOwner::prepare()`, but VST3 hosts never call `prepare()` during playback; a 40-minute
  field log contained none of these lines. The session actor is the only periodic point that is
  independent of the window and not on the audio thread; it exists from the end of recording
  (`arm_capture_rendering` creates it) and runs every round.
- **Completion event carries no progress.** It used to carry `progress: 1.0` on success, and the
  frontend cleared its high-water mark on `active:false` and then wrote this 1.0 back to the bus,
  so the chip kept showing "100%" after the job ended until the next 250 ms snapshot.
- **`ApplyOutcome::Silent`.** The generation really is processed: retrying gives the same silent
  verdict and not writing `applied` would resubmit a render job every round, burning CPU. The
  error is cleared because the user may have just gone from "has audio" to "MIDI only"; the old
  NoRenderableClip red text must disappear since having no audio is now correct.
- **`ApplyOutcome::Nothing`.** The host published an empty model for a moment (every few hundred
  ms while dragging a clip). Writing `applied` would mean "this generation is done" while real
  content has not arrived; the next retry is the hand that catches it. Empty rounds back off
  (`DocumentSession::empty_round_retry`): a fixed 150 ms would start seven threads and clone seven
  workspaces per second during a drag while every round publishes nothing.
- **Only terminal errors stop auto render.** Any non-empty `error` used to stop it, but
  transient conflicts like `Conflict: workspace scope or curves changed` ("host state changed
  once under our feet") were also written as error, permanently stalling auto render until the
  user refreshed manually. Terminal ones (panic poisoning / document closed / lease revoked)
  still stop: replay would only fail again.
- **`<` not `!=`.** `submitted` is incremented after `try_send`, and the worker may take and
  process the request before the increment (`processed` rises first). With `!=` that transient
  overtake reads as "pending work", retrying every 1 ms; in steady state a render request storm
  (or the reverse, starvation). The meaning is only "queued changes remain unprocessed", i.e.
  `processed < submitted`.
- **Auto-write sleep clamp.** After a command the loop deadline may be a render retry seconds
  away; without clamping, auto write would be delayed past it. The 10 ms floor only makes the
  next round recompute at once when the due time has passed; it is not a busy wait.
- **A reload re-arms the budget.** A reload is "the user really did something"; otherwise a
  synthesis that failed earlier would refuse this new request because the budget is exhausted.
- **Read-only commands do not schedule analysis.** `schedule_analysis` clones the whole timeline,
  refreshes source fingerprints and re-runs clip candidate selection, and the 250 ms status poll
  (`plugin_get_apply_state`, read-only) hits it every poll during playback: four lines of
  `schedule_clip_pitch_jobs` per cycle (cache HIT -> nothing to do). The trigger surface is
  unchanged: audio-changing commands still schedule; a read-only command that happens to trigger
  a reload (generation moved) still schedules, since that is when fingerprints need a new look.
- **Every command failure logs one line.** This is the single exit for all actor command
  failures and used to be completely silent: the frontend saw `Invoke failed: ...` with no
  plugin-side reason. Rate limiting is bucketed by command name (one line per 10 s plus the
  suppressed count). The level depends on "did we handle it" (`errors::is_caller_handled`): the
  class with a definite frontend branch (waveform degrade, waiting for authorization) is not a
  fault and drops to DEBUG.
- **Idle sweep.** Only when the queue is idle one stale temp directory is deleted, one at a time,
  so the command queue can be served on the next tick (no more "reopening a project synchronously
  deletes 838 MB and times `get_runtime_info` out at 30 s"). It does not run in tests: the test
  process would scan and delete real user directories, slow and dangerous (deleting a large
  WebView2 profile can hang test exit).

## `EditorSession::state` (apply-state snapshot)

- **Pending in-flight media.** The criterion is the document side's `media_in_flight_items`
  (same classification as `decorate_host_media_locked`). The three causes of `unavailable`
  (folder parent track / sample read failed / unclaimed past the deadline) are all terminal;
  counting them as "in progress" would pin the apply state at pending forever, a spinner that
  never ends.
- **The status bar answers one question: is what you hear the current edit.** The old code also
  counted housekeeping (material materialization / background snapshot refresh) into `pending`,
  which the frontend showed as "applying automatically..." while the user had changed nothing;
  it appeared at **every** playback start so users learned to ignore it, and when it mattered
  (an edit not taking effect for a long time) they would not see it. Now four exclusive readings,
  each mapping to a user-perceivable consequence: `preparing` (no servable output yet: cold start
  / material not materialized), `stale` (output exists but is not the current edit: truly
  "synthesizing"), `awaiting-analysis` (waiting for pitch analysis and the root will really
  produce), `current` (output is the current edit: "applied" or nothing shown).
- **Three error layers merge once.** `self.error` is terminal (needs user action), `render_error`
  is "this round did not land", `host_error` is a host-reported prepare failure. Code and long
  detail belong to the render layer only; the wording of the other two is already user-facing.
- **Mode in the snapshot.** Bootstrap is computed at window creation, while the form is only
  settled after a 5 s grace period following `setActive`, so a window opened early always read
  `ara_only` and frontend mode branching (the recording panel's auto reveal) lacked the real
  answer. The snapshot is polled every 250 ms: a ready-made, timing-independent channel.
- **`analysis_pending`.** Analysis is the only step that can last long (neural analysis of
  minutes of material is slow) and it used to be hidden under `pending`: users could not tell
  "stuck" from "running". The frontend splits the status chips into analyzing / synthesizing /
  applying.
- **`rendering_active`** is derived state: the frontend lights the chip from it rather than only
  from the `playback_rendering_state` event stream. Events use `try_send` (dropped when the queue
  is full), and one lost `active:false` would leave the chip lit forever; the snapshot re-reads
  every 250 ms and self-heals.
- **`render_progress` / `render_pass`.** `0` is a real reading ("just started"), `null` means no
  progress. The ticket lets the frontend reset the previous round's high-water mark; it is the
  same number as the event `pass`, so the two channels never disagree.
- **`host_bypass`** (active / bypassed / unknown): when bypassed the plugin deliberately does not
  render (the host will not fetch output); the status bar says "bypassed, not rendering" instead
  of "synthesizing", which would make users think it is stuck.
- **`audible_state`** is the only field that drives status-bar text. `pending` stays for
  diagnostic bundles and "stuck" detection but drives no text.
- **`edit_health`** ("was my edit adopted"): write-back rejected / skipped / no baseline /
  protected / replay exhausted are all in this one reading. Of the 11 fallback paths in section
  1.3, 9 had no string at all, so the only thing a user could do was "draw it again". It drives
  no text, it only makes "not adopted" a queryable fact.
- **`busy`.** `plugin_get_apply_state` answers a same-shape `busy` payload when there is no cache;
  the frontend treats "not computed yet" as transient, not as a red error.
- **`errorCode` / `errorDetail`** are append-only: the frontend shows `error` on one line and uses
  `errorDetail` for the tooltip / report attachment; the status bar main line is always one
  actionable sentence.

## `Playhead cadence readout`

The playback-position cadence readout is diagnostic and kept in the backend because every
frontend poll lands on that fast path, so "how long between two samples" is measurable there and
shares its source with whether the UI thread was busy, which is the only cause of a frozen
cursor. Cursor stutter has three causes (sampling channel stalled, extrapolation clamped, bad
correction policy) that look identical in the log without this number.
