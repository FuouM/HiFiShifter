# playback.rs

Source: `backend/hifishifter-plugin/src/render/extension/playback.rs`

Playback bookkeeping of the extension owner: stream position, gating, block splitting and output
release, plus two slice helpers. Most of the code runs on the audio thread (atomics only, no
allocation); several comments in the source keep only a one-line summary and the reasoning is here.

## `ExtensionOwner::note_stream_geometry_probed`

Per-stream geometry + effective position + phase, three rules (no fourth, no budget):

```text
A  anchor:      !had / playing_rising / recording_rising / cycle_wrap
                => domain_offset = 0, anchor = raw_start, counted_run = 0
B  keep going:  the host reported no new position (raw_start == last_raw)
                => position = anchor + frames delivered (no upper bound)
                   (prefer continuousTimeSamples / projectTimeMusic when they advance)
C  reconcile:   the host reported a new position (raw_start != last_raw)
                => position = raw_start + domain_offset (the host always wins, never "corrected")
                   the difference goes to the capture side: within counted_run => bookkeeping
                   fix; beyond => time-base switch (head shift) or a real seek (new segment)
```

### Why a position retreat is no longer always a new pass

A retreat has two causes with opposite handling: a user seek / loop wrap (a new segment is required)
and the host changing its time base (VEGAS Event-level FX: the start window reports the absolute
project position and, after it, the event-relative position). In the second case the audio is
continuous and a new segment would split one performance in two, leaving the timeline with "the first
0.6 s at 31 s and the rest at 0". The distinguishing quantity is not position but whether the counter
had authority in this pass: `counted_run > 0` means the host did not report positions for a while, so
the number it reports now is from another domain and not comparable; audio continuity is kept and the
difference of the two domains is stored (`domain_offset`). `counted_run == 0` means the host kept
reporting, so a retreat can only be a seek.

### Why the 1.5 s tolerance and the "latched offset" were removed

The old implementation judged "the host position lags our accumulated clock by no more than
`POSITION_DRIFT_TOLERANCE_SEC`" as "host reading lags", kept using the accumulated clock and latched
the difference for every later block. When the user returned to the start and replayed 0.7 s, the
difference was exactly -0.7 s, within the tolerance: the position was forced to "end of the previous
pass + block length", the whole pass was shifted by one loop length, and once latched `offset_valid`
was never cleared (only a new start / loop / a jump above 250 ms cleared it), so the whole session used
that path. That is the user's "repeating 0.7 s, the content does not match what it should output".

The lesson is structural: wherever two clocks exist an arbitration is needed and any arbitration will
misjudge some real operation. So there is none here: when the host reports, the host is followed (R3);
when it does not, frames are counted (R2), and that count is checkable: as soon as the host reports
again R3 takes over, and the difference goes into `jumps` and to the capture side for bookkeeping
correction (bridging / pruning), never turning into a seek.

### Why R2 must remain

In the field VEGAS freezes `projectTimeSamples` during Capture playback. "Advance by frames each
block" is then the only self-consistent conversion; it is legitimate bookkeeping, not a guess, and
removing it would turn the take into one large hole.

### Pinned feed streams

A pinned stream's host gives no position (raw stays pinned or stops at the last playback/stop
playhead; VEGAS Render As measured r3 = 893720 = 18.62 s); it gives only content order. Two variables
for two domains, never assigned to each other: `position` (tape bookkeeping domain) = frames fed
before this block, always from 0; `project_position` (project domain) = computed by `project_map`
from the segment position, `NO_POSITION` when unmapped (output falls back to passthrough, the UI
keeps its last beat). Before, the two shared one `i64`, so "is feed-domain 0 project 0" could only be
answered by an environment variable, and both answers were wrong. The anchor is also written, since
`last_position` decides "continue / rewind" for the next block; leaving raw there would record every
block as a jump (`clock_rewinds` inflated and `pass_rewinds` unreadable).

### Start-window evidence

The window is opened by non-silent, non-repeated blocks on an armed (or material-holding) instance:
a stopped host also delivers blocks with content (input monitoring), where the position must stay
frozen, and "FL Studio style" repeats of one non-zero buffer must never reopen the window every block.
The old code opened the window only on `!had` (first block after a geometry reset); in the field
(2026-11-22 take 3) an armed block arrived first, `had` became true, the window never opened and 32768
frames of real content were gated away.

### Stopped silence vs start-window silence

Both are all-zero blocks and only the latter is playback time. What separates them is what the block
before the rising edge was doing: the start window sends silence and raises the playing bit when
content appears, while a stopped repeat re-sends one content buffer. The old criterion was "the counter
has accumulated more than one window", a quota rather than a fact, and always true in non-realtime
preview / offline render; the previous block's `kPlaying` is now asked directly.

### Audio-thread logging

The pass-change line used to be a `log::debug!` on the realtime thread (global log mutex, `speed`
formatting allocated), while the VST3 boundary tests pin "zero allocation during process"; one
unpredictable block is one dropout, and the line describes a normal pass change. The audio thread now
does a few stores and the host tick assembles the same line (`ExtensionOwner::report_capture_passes`).

The feed begin/end lines, the tape alignment lines and the no-mapping note follow the same rule: the audio thread queues a plain record (`rt_events.rs`) and the actor heartbeat formats and logs it.

### UI playhead correction (`playhead_offset`)

The feed position is not the host UI playhead. VEGAS render caching makes the FX feed lead the host's
own playhead: after press play, ~0.66 s of audio flows into the FX (kPlaying=0, raw pinned at the press
point), then kPlaying arrives together with a transport position advanced by delta (36016-38084
frames in the field). The host cursor moved forward meanwhile, but how far depends on the host start
latency, which the plug-in cannot read. So the correction is neither delta nor delta - W:

* inside the warm-up window (kPlaying=0, raw pinned, position advancing): offset = position - raw and
  the published position = raw (cursor pinned at the press point);
* the stop block: the host leaves its cursor at raw_start while the feed has reached last_position;
  the difference is the measured render lead `render_lead` (trustworthy only on a stop transition from
  "last block was still playing"; a seek landing does not count), and the next rise uses it directly;
* the kPlaying rise: use the measured lead if there is one, else publish the warm-up window midpoint,
  an unbiased estimate between the press point and the window end. Subtracting the whole delta biases
  left (field -0.6 s) and publishing the window end biases right (field +0.3 s);
* new pass / new stream / stopped false position: zero (the feed domain realigns; no window evidence
  means no correction). During playback it stays constant (both advance at 1x).

It applies only to the UI publish: tape bookkeeping must stay in the feed domain, because the
correctness of capture placement (the fixed "start beat misaligned" bug) rests on "position = the
project position of the host feeding this block's content". The correction follows only
`publish_capture_block` and the realtime UI readout.

### `resync` limit

The limit is `counted_before` or `advance_before` (the larger): the capture side asks "how many frames
could our clock have missed", which covers everything we advanced ourselves, whether by the counter
(R2) or by the continuous/music fallbacks. Counting only the counter reads 0 in the VEGAS start window
(position retreat taken over by the music table, `counted_run` cleared), so a ~5.3k-frame bookkeeping
gap would be judged a Gap and the take sealed at the seam.

### Session boundary (`reset_transport_session`)

The complete trigger chain of issue 3: (1) on stop only capture is paused, and `StreamGeometry.seen` /
`last_position` / `last_playing` plus `stream_playing` / `stream_recording` stay at "the previous pass";
(2) the first block of the replay has the same raw as before the stop and no kPlaying rising edge, so
phase = Resting; (3) output arbitration returns to the old take's processed snapshot; (4) `latch_rung`
latches by pass and the pass number is unchanged, so the whole new pass keeps reading the old tier.
All four are needed: stream geometry, per-stream playing/recording bits, rung latch and capture clock.

## `project_position_for_tape`

The single tape -> project conversion entry. Three consumers (parameter curves, processed snapshot, UI
playhead) need the project position and "which tape frame" has one source; writing the conversion once
means no path can invent its own position (the two previous misalignments were "two paths each invented
a start"). `first_raw` and `hint` are different things: `first_raw` is the host reading of the stream's
first block (fallback of `HFS_CAPTURE_MAP=raw`); `hint` is this block's host reading (picks "which
segment is being fed" when there are several takes). Neither is trusted and neither takes part in the
default conversion.

## `capture_transport_running` / `capture_should_emit` / `emit_allowed`

`kPlaying` and `projectTimeSamples` are not updated atomically: for the few blocks after a host switches
from stopped to playing, the position already advances while the playing bit may not be set yet.
"Position advances" is a host-independent hard fact (true playback must advance, a pinned position
means stopped). It serves one decision, "clear output on stop": clearing is right (at a fixed cursor
the same small segment would be sent repeatedly and sound like a hum) but the playing bit must not be
the sole criterion, or every playback swallows its start (report: no output for about 1 s after play).

Hosts also legitimately report `kPlaying == 0` on prefetch / scrub / loop-wrap blocks whose output is
played later; clearing them via `apply_gate_fade_out` produced "a silent break every little while".

The three gates once each had their own criterion: the first (`capture_should_emit`) let the start
window through, the second in `capture_stage` looked only at `allow_output`, so every block the first
passed was faded to zero and the promise "output inside the window is continuous" never held. They now
share one predicate (`emit_allowed`).

## `allow_output_for`

Bound (ARA) instances must take part: this used to return true for them on the theory that "silent on
stop" is decided by `kPlaying` in `capture_should_emit`, but `kPlaying` is unreliable on prefetch /
scrub / loop-wrap, so that path had neither a position criterion nor a reliable bit and faded every
misjudged block to zero. Zero-frame blocks do not take part (a parameter flush; counted among
"consecutive blocks not advancing" it would swallow 10-20 ms of the next real block). The repeat
criterion is "same start" only, block length excluded, because hosts vary it (VEGAS alternates 1200 /
848) while a repeated delivery keeps its start; mixing length in would make every block of a stopped
cursor look new and loop one small segment. T20: a single-block jitter does not silence. `kPlaying` was
tried as the boundary and broke FL Studio, whose `kPlaying` is often 1 when stopped while repeated blocks
at the same position must fade out; the criterion is "consecutive blocks not advancing", and the tests
`a_repeated_realtime_block_is_silenced` and `a_pinned_block_with_playing_one_is_silenced` pin both sides.

## `read_position_jump` (T3)

Four rules: no previous block means no jump; crossing a pass is not a jump; the same position is not a
jump; a difference smaller than a fade band is absorbed by the fade. The core criterion is the expected
continuation (`previous + previous_frames`), not the previous block start: the old implementation
subtracted the previous start, so any continuous playback (difference = block length > 64) was a jump
and the whole block passed host audio through, hard-joining dry and synthesized signals every block,
which was the click. A loop wrap returns the block start to the loop start while this function compares
with the previous block end, so without excluding it every lap would arm a seam fade.

## `capture_observe_block`

Observation and capture are kept apart from the output stage: `process` calls `capture_stage` only after
the `num_samples == 0 || num_outputs == 0` early return, so "the host did not connect our output bus"
(unrelated to recording) would make the plug-in capture nothing and never set `saw_context`, leaving the
record button permanently grey. Recording needs only the host project position and the host input.

Observation happens even unarmed because the record button gate (`canCapture`) reads `saw_context`;
when observation came only after arming it needed "record once to be able to record".

## `capture_stage` and its output decisions

* Recording is arbitrated first and the defensive clear comes after: output while recording is the host
  audio the user is monitoring, which must not be affected by "stopped repeat suppression".
* Without a project mapping the snapshot is not read: snapshots are published in the project domain, so
  without a mapping the only honest output is passthrough. Reading anyway fell back to host audio through
  `layered` outside the snapshot window, so the readout said `output=processed` while the first N seconds
  sounded original. The log level follows the reason of absence (see `AnchorAbsence`): the first 1-4
  blocks of a render are -102 dBFS digital silence and 128-frame short blocks that the probe by design
  does not finalize, and the passthrough outputs the same silence, neither a fault nor something that
  should look like one.
* Read-cursor jump: a jump now takes one crossfade, no longer "whole-block passthrough", which was
  itself a switch of source (a block can be 6 s; hard cuts on both sides) and the audible click was that
  protective action. Position has one authority (R1-R4) so a jump can only happen at a pass boundary.
* ARA instances: `layered` is always true. The old `layered: !ready` wrote true zeros outside the
  published snapshot range once ready (out-of-range prefetch, tail alignment, stale origin while the
  snapshot is rebuilding), and the host baked those zeros into its ARA render cache and replayed them
  until a full re-render (the user's "reload"). Falling back to the host input is correct ARA semantics:
  the playback renderer already receives the item's original audio on the input bus and the plug-in only
  decides which part changes; in REAPER 7.85 our output equalled the source file block by block where
  there was no snapshot. If the host gives silence on the input bus (typical of ARA-only hosts) the
  result is sample-identical to the old behaviour, so this change can only turn silence into original
  sound. It also makes the readouts true: `uncovered` / `input_peak` are recorded only by the layered
  copy and with `layered == false` were constant `0` / `n/a`, which is why "intermittent" took three
  investigations with no readout.
* Offline pass does not monitor: with a single offline pass, passthrough would write the input audio into
  the product, which users take for the processed result. Silence is honest; the pass only brings the
  material in and a second pass (export disarmed) is the result. VEGAS Render As does not set `kOffline`
  (the whole render is `setupProcessing mode=0`), so `!offline` is not enough and two positive pieces of
  host-behaviour evidence are required: `pass_kind == Realtime` and `host_is_live`.
  `HFS_PASS_KIND=off` disables only the first.
* "Not monitoring" must clear explicitly: the branch writes no part of the block and the caller returns
  at `Handled`, so the output buffer keeps old content (the input audio on in-place hosts).

## `diagnostic_silence_applies`

Diagnostics (benchmark / warm-up) compete with the realtime audio thread for the same cores (ORT's CPU EP
spins by default); a thread budget only lowers the probability and cannot guarantee "no sound". It is the
same criterion as the stand-alone app's audio callback (`hifishifter_kernel::diagnostics_busy`; `mix.rs`
in `src-tauri` has the matching comment); before, only the app consumed it and the plug-in readout the
module doc promised did not exist. Only the realtime stream is muted: export/bounce renders want the
product. Capture and clock are untouched.

## Slice helpers

Cycle region: loop identity is `(loop_start, loop_end)`; grouping by start alone would merge two
recordings made after the loop length changed, and the end is also the region-length source for
projection, so computing the length twice would drift. `ProcessContext` has no sample position for the
loop end, so it is derived from music time.
