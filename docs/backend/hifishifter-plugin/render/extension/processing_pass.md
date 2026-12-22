# processing_pass.rs

Source: `backend/hifishifter-plugin/src/render/extension/processing_pass.rs`

ProcessingPass is the local cursor for offline rendering and the "frozen preview".

## Why it exists

An offline render (process_mode=2) has no trustworthy host playhead. The VEGAS "apply
non-realtime Event FX -> preview" case is subtler: it is process_mode=0 + kPlaying=0 with a fixed
`projectTimeSamples`, yet the input audio keeps arriving and its content changes. The old
implementation treated it as a realtime stop and froze after the 1 s start window, which users saw
as "only 1 s recorded".

## The preview starts at the first block

The old implementation required the candidate to be continuous for 0.75 s before confirming, and
only then used `rebase` to shift the already written absolute segment back into the event domain.
Field `rebases=0` showed it never confirmed; even when it did, the shift left a discontinuous
prefix. Now the first block already enters the candidate and is written with the local cursor (0 at
the event start); confirmation changes state only, never positions already written.

## A refuted candidate rolls back instead of being discarded

A preview and the first block of a real transport look alike (`kPlaying=0` + fixed raw). During the
candidate, blocks are written by cursor; as soon as the next block proves real transport
(`kPlaying` rises or raw moves), the whole take is shifted back to the raw domain
(`rebase_take(+origin)`). No audio frame is lost and no recorded pre-roll is discarded, which is
much safer than "discard the whole take when refuted".

## `CapturePassKind`

`kOffline` is not enough: VEGAS Render As does not set it. In the field the whole render had
`setupProcessing mode=0`, `stream=realtime` and never `mode=2`. The "offline" bit was therefore
false during the render, and it decides the output (passthrough vs silence): passthrough would
write the input audio into the product, which users take for the processed result.

The three criteria are direct host-behaviour readings, not guesses:

* feed speed: frames fed per wall-clock time / sample rate. A field render was 1,520,704 frames /
  365 ms, about 4,165x realtime; live playback is always 1x.
* feed length: `kPlaying` stays 0 while the stream already exceeded the start window (1 s). Live
  monitoring has no such shape (real playback raises `kPlaying`).
* host flag: `is_offline` / `setupProcessMode == 2` (hosts willing to tell the truth).

Any one decides "render", and the verdict stays for the whole pass (same lifecycle as
`render_run`). Realtime playback (`kPlaying = 1`) is never a render and is checked first, otherwise
a normal buffering burst would be judged a render and mute the output during recording.

* `RENDER_SPEED_X = 4`: live jitter (host buffering plus a seek catch-up) does not exceed 2x, so 4x
  can only come from a render not paced by wall clock; the field 4,165x leaves three orders of
  magnitude of margin.
* The behaviour switch `HFS_PASS_KIND=off` exists because "a host's block sequence happens to look
  like a render" cannot be enumerated offline; it is a one-key return to the old `kOffline`-only
  criterion, the same discipline as `HFS_PINNED_FEED` / `HFS_RENDER_RUN`.

## `PREVIEW_CANDIDATE_CAP_SEC`

After the host stops it keeps sending silent blocks; without an upper bound the candidate would
turn the whole stop into a longer and longer "preview". Past the cap without content, roll back to
the raw domain and exit.

## `RENDER_RUN_IDLE_MS`

The old implementation separated passes with a 2 s wall-clock gap on the theory that VEGAS chunks
are only tens of milliseconds apart. Field evidence disproved it: chunks are 4 s apart (disk write
plus the host's own re-layout), so every chunk of one render was judged a new run and the cursor
went back to 0, giving "the first 0-1 s replayed over and over". Wall clock was the wrong criterion
there; position information is always available (see `render_run_continues`) and time is only a
fallback when there is no position to go by.

30 s: in a Render As of a 30 s project, chunk gaps are seconds, while "user stops, thinks, renders
again" is usually far longer than 30 s. Situations needing an immediate break (playback, edit, user
stop) have their own explicit signals and do not depend on this cap.

## `RENDER_RUN_MAX_PASSES`

The continuation criterion is "host position continuous", but when the same range is rendered twice
the second render's first block position can also be continuous with the previous one (especially a
pinned position). The cap turns "criterion failed" into an observable fallback: past it a new run
opens and a Warn is logged, instead of continuing forever.

## `render_run_continues` (R-run-1 / R-run-2)

The criterion decides "is the rendered audio right": one wrong verdict repeats the first seconds of
the whole file. A pure function can be unit-tested and reproduced from the `[capture] pass begin`
diagnostic line. There is no wall clock in it: a run boundary is whether the host is still doing the
same thing. Position always exists, so only position counts; chunk gaps of seconds, `setActive`
loops and disk stalls are not boundaries (they used to be, see `RENDER_RUN_IDLE_MS`).

## `preview_idle_limit`

Two tiers: with no run active, 2 s of silence means the user stopped and finishing early is best;
with a run open (between chunks) 2 s would split one render into N segments (field VEGAS chunk gaps
are 4 s, up to 16.6 s). The tiers share one criterion so that "which kind of stillness" is decided
in one place.

## `RenderRunTail::raw_start`

VEGAS's frozen preview pins `projectTimeSamples` inside a chunk (the position advances entirely in
the local cursor), so the "last block position" equals the "start position of this pass"; that is
what continuity detection relies on.

## `ProcessingPass` fields

* `candidate_local` / `candidate_offset`: during the candidate the domain can go from Pending to
  Project, and the domain at confirmation does not say where the candidate blocks were written.
  Storing it lets confirmation compute the right local start and whether a shift is needed.
* `run_first_*`: `run end ... frames=0` needs interpretation. It can be "run opened but not one
  block written" (a preview pass interrupted by playback at once) or "written but miscounted"; the
  field line `run end id=1 passes=1 frames=0 reason=play` could not tell which. With the first
  block's raw/local, 0 frames distinguishes "not started" from "started but not written".
* `pass_start_cursor`: "host advanced X frames" is the next block of the same render only when it
  equals "this pass consumed X frames"; both are relative to the pass start, so the start must be
  stored rather than comparing with the current cursor.

## `render_run_enabled`

It used to default to off, waiting for the evidence "every pass's `local` starts at 0"; the field
log supplied it (six passes all `local=0`, `same_run=false`, `run` incrementing each time). Keeping
it off would knowingly leave the defect to users. The switch stays for one purpose, field
comparison: `HFS_RENDER_RUN=0` returns to "every pass reads the snapshot from 0" without a new
build. A `OnceLock` is used because the function runs on the audio thread: getenv happens once (the
first processing block in the process), then it is an atomic read.

## `record_run_tail` / `invalidate_render_run`

The tail lets the next `begin` decide "next segment of the same run" vs "a new render"; a wrong
verdict repeats the whole audio (cursor reset every time). If no block was seen there is no
position to continue and nothing is recorded; this also blocks half of the "same render twice" risk
since a second render whose first segment produced no block leaves no tail.

`invalidate_render_run` must be called for every "this render ended" signal: user stop, capture
clear, playback rise, timeline edit, idle timeout. Distinguishing it from a chunk boundary is the
core point: the old implementation treated `setActive(false)` (a VEGAS chunk boundary) as an end
signal, so every chunk became a new run with the cursor reset, and the rendered file was "the first
0-1 s replayed".

## `end_run` and the pending `run end` line

`end()` is chunk-boundary semantics ("this segment is written, leave the tail for the next one").
Termination semantics must be separate, or "which kind of end" is only distinguished by call-site
comments, which is exactly how R-run-3 went wrong.

`end_run` only writes atomics and does no `format!` / logging because `note_preview_block` reaches
it on the host audio thread (a playback start interrupts a frozen preview): the `run end` line
needs `format!` (heap allocation) and then the log pipeline lock, which RT discipline forbids. The
readout is stored in a pending slot and the whole line is left to `take_pending_end_log`, the same
division as the `[click]` ledger. The readout is stored first and the sentinel last, because `take`
goes by the sentinel.

Callers: "idle" / "stop" call sites are already off the audio thread and print on the spot; the
"play" line from the audio thread is printed by the session actor heartbeat, a beat later than the
realtime callback, which is fine since the line needs "whether and why", not punctuality. It returns
the line rather than logging so tests can assert it verbatim and the caller chooses the level.
`first_block` / `ended_at` are for `frames=0`. The first block uses a "seen" bit rather than a
sentinel because `raw` and `local` can legitimately be 0.

## `note_preview_block`

* It must be called before HostClock, else a mode=0 preview is taken by the realtime start window,
  freezes after 1 s and never gets here.
* A moving host position has two possibilities, only one of which should end the pass. The old
  implementation always called `end()`, but VEGAS chunks advance exactly like this (the position
  moves by "what the previous segment consumed"), so every chunk became a new pass with the cursor
  back at 0: "the first 0-1 s replayed". An advance equal to the frames this pass consumed is the
  next block of the same render and the cursor keeps going.
* A continuing pass must not be reset to 0 by "recompute from origin": if this pass resumed the
  previous run's cursor, the candidate's local start is that cursor, and recomputing gives
  `first_raw - origin` (always 0 in a chunk), which would cancel continuation.
* `position_progress_is_continuous` uses consumption instead of block count because VEGAS chunk
  lengths (0.5 s, 0.79 s, 2.25 s all seen) and block sizes (1200 / 848 alternating) vary; the only
  invariant is that the host advances by what it just rendered, which is exactly the frame count
  written into the cursor. It holds only in Active: during the candidate HostClock writes by raw and
  the local cursor does not advance, so any raw movement means real transport has started.

## `note_feed_progress`

It runs on every audio block, so it only does atomic writes; the division happens once per 250 ms
window and otherwise there are two `fetch_add`s. Realtime playback is judged first because with
`kPlaying = 1` a buffering burst would be misjudged a render and mute the output while recording.
The second criterion (feed length) catches a `kPlaying`-always-0 stream beyond the 1 s start
window, a shape live monitoring does not have.

## `end_if_quiet`

The two kinds of stillness must be separated: with no run active it is an ordinary preview going
quiet (2 s, `PREVIEW_QUIET_MS`); with a run open (between chunks) the host merely stops sending
blocks for a while (VEGAS chunk gaps are 4 s, up to 16.6 s), and 2 s would split one render into N
segments with the cursor reset each time. `RENDER_RUN_IDLE_MS` is the fallback there. The tail must
be dropped with the ending: reaching here means the host stopped doing the same thing, and leaving a
continuable tail would make the next render's first block inherit this cursor (new file starts
mid-way).

## `note_component_deactivated`

R-run-3 once treated `setActive(false)` as a hard "this render ended" signal. Field evidence
disproved it: a VEGAS chunk boundary is one setActive cycle (16:19:31.962 `setActive(0)` -> 32.671
`setupProcessing` -> `setActive(1)` -> next chunk, then `pass begin` shows `local` 0 again).
Treating a chunk signal as an end signal makes continuation structurally impossible. The signals
that really end a run come from their own entries: playback rise, unexplained position jump, sample
rate change, timeline edit, user stop, idle timeout.

## Other items

* `suspend_processing_preview` cannot go through `note_processing_stopped`: a VEGAS non-realtime
  preview may call `setProcessing(false)` between every 1 s chunk, and ending the pass would zero the
  cursor and clear stream geometry, so the next block restarts from a candidate and never joins
  ("only 1 s recorded").
* `tick_preview_quiet` is public because it belongs to the shared lifecycle sequence (called next to
  `capture().service()` in the `editor::session` actor heartbeat); shell integration tests must
  reproduce host stop behaviour through the same entry instead of copying a "quiet criterion".
* `take_pending_run_end_log` hangs off the heartbeat because the "play" end happens on the audio
  thread where only atomics may be written; the actor is the only periodic reader that is
  independent of whether a window is open and not on the audio thread, on the same supply line as
  `[capture] pass` / `[capture] clock`.
* `end_processing_pass` uses `end_run`, not `end`: a user stop is the clearest "render ended" signal;
  `end()` would leave the tail for the next one, and the user's next action may be a different
  render, which would then write on from the previous cursor and start mid-file.
* `note_event_origin` needs a confidence: the first value learned may be wrong (copy/paste of Event
  FX brings the previous event's origin, and a misjudgement can write 0). `confidence = 2`
  (component state / confirmed domain switch) overwrites, `confidence = 1` writes only when fully
  unknown.
* `setup_process_mode` is public because both formats align on it in diagnostics and it is the only
  direct readout of whether offline preparation happened (shell tests assert `clap.render.set` really
  reached the shared setup sequence).
* `note_offline_block` takes three format-neutral facts instead of the VST3 `ProcessContext`: the
  shared layer had learned one format's ABI, and CLAP could only wire it by faking a VST3 struct (so
  it did not wire it; see `observe_input_block` in render_block.rs). An offline pass needs only the
  host project position, block rate, process mode and frame count.
* `capture_preview_allowed` no longer depends on the host name in `initialize` (wrapper hosts such
  as sfvstwrap return unknown from `getName`); identity is resolved in `Processor::create` /
  `setupProcessing`. There is no generic fallback: the same shape in other hosts may be a stop or a
  pre-roll, and a fallback would misjudge a Track pre-roll as a preview and change election and
  output semantics. Preview is only open for the VEGAS family and setup mode 2, and only while armed
  (unarmed recognition would let the pass take HostClock and position publishing but record nothing).
