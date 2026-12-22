# stream.rs

Source: `backend/hifishifter-plugin/src/render/extension/stream.rs`

Per-process-stream block geometry, activity window and output seam state. Everything here is
read and written by the audio thread and is lock-free (atomics only).

## `StreamGeometry`: position bookkeeping has one clock

There used to be **two** clocks: the `projectTimeSamples` reported by the host, and a
cumulative clock the plugin counted from block lengths (`virtual_position` +
`host_clock_offset` + `pinned_frames` + 4 window atomics). The difference between them was
arbitrated by a 1.5 s tolerance, and within it the cumulative clock was always trusted.

The consequence: **a user returning to the start and playing again (a 0.3-1.2 s loop) falls
inside the tolerance**, so it was judged "the host reading lags", the position was forced to
"end of the last pass plus block length", and the whole pass was shifted by exactly one loop
length. This is not a parameter problem that tuning the tolerance can fix: as long as two
clocks exist, an arbitration is needed, and any arbitration will be wrong on some real
operation.

Now there are only three rules (A/B/C of `note_stream_geometry`): **the host's position
report wins every time it comes; between two reports the position advances by the frames
received (no upper limit); across passes everything resets to zero.**

### `anchor`

The anchor of this pass is the position the host reported **last**. A single `i64` is enough:
`R1` (new pass) and `R3` (host reported a new position) overwrite it with the value the host
just gave, `R2` (host did not move) only reads. "Is the anchor valid" is therefore answered
by `seen` and `pass` together and needs no separate `anchor_valid`.

### `frames_since_anchor`

It is "frames already delivered" and not "previous position plus block length": the pinned
start does not necessarily fall on the first block, and accumulating delivered frames aligns
the position from the start without depending on which block opened the latch.

### `counted_run`

Consecutive frames of this pass whose position is given by the **counter** (the host did not
report a new position). It is a **fact**, not a quota. The old implementation had **two
budgets** here (`advance_limit` and `activity_budget`, both equal to `PRE_ROLL_CAP_SEC` = 1
second). A budget is not a criterion: it can neither prove "time is running" (real playback
beyond 1 second was cut off; non-realtime FX preview got stuck at exactly 1.025 seconds) nor
refute it (when the host really stops, it just happens to run out).

It now answers three **verifiable** questions:

1. `start_window`: is this pass's counter window still open (the stretch where silence is let
   through as well);
2. `resync_limit_frames`: does the difference, when the host next reports a position, fall
   within "how many frames we may have missed" (inside = bookkeeping correction, outside =
   timebase switch / real seek);
3. `new_pass`: when the position goes backwards, does the counter have authority in this pass
   (if so, the host changed its **timebase**, it is not a seek).

It must be monotonic and unbounded: the only reason continuous audio was ever cut in two was
that a limit was set on this number.

### `domain_offset`

The position-domain offset of this pass: the fixed difference (frames) between the host
reading and the true continuity of the audio. VEGAS Event-level FX report the **absolute
project position** inside the start window and **event-relative position** after the window
ends (measured: `raw` jumps from 31.091 s to 0). The audio is continuous, so this is not a
seek, but the two readings differ by a whole event offset. The offset equals "how long the
counter had authority in this pass": the host's new domain restarts from **the start of this
pass**.

Hence `position = raw_start + domain_offset`, the whole take lands in the new domain (Event
start = project start) and not one frame of audio is lost. It is cleared on `new_pass` (a new
playback, where the host's domain is authoritative).

### `playhead_offset`

The **UI playhead correction** (frames): the current difference between the fed position and
the host UI playhead.

Why the UI cursor cannot use the fed position directly: VEGAS's render cache makes the FX's
**fed position** lead its own UI playhead. After pressing play it first pours in about 0.66 s
of audio (kPlaying=0, raw pinned at the press point), then hands kPlaying over together with
a transport position **advanced by delta** (delta = 36016-38084 frames in the field). What
actually has to be subtracted is the lead of the host render cache over the cursor,
`render_lead`, which is **not equal** to delta: during the warm-up window the host already let
the cursor walk away from the press point, and how far depends on how long the host took to
start playback (the plugin cannot read it). So:

- the stop block can measure the real lead (`last_position - raw_start`), stored in
  `render_lead` and used directly at the next rising edge;
- until measured, the rising block publishes at the **midpoint of the warm-up window**, an
  unbiased estimate of where the cursor lies in [press point, window end]. Subtracting all of
  delta is biased left (2026-11-22 field: -0.6 s); publishing at the window end is biased
  right (second field session of the same day: +0.3 s).

Maintenance rules are in the `playhead_offset` branch of `observe_input_block`. It changes
**only** UI publication (capture publication and the realtime channel) and never touches tape
bookkeeping: the tape must stay in the fed domain, and capture placement correctness depends
on it.

### `render_lead` / `pre_roll_window`

`render_lead` is the measured lead of the host render cache over its UI playhead (frames);
meaningless while `render_lead_valid` is false.

How it is measured: on the stop block, the host parks the cursor at `raw_start` while the fed
position has already moved to `last_position`; the difference is the distance "render ahead,
cursor behind". It is measured only on the `last_playing && !playing` transition (a seek
landing point is not a lead), and must fall within the last warm-up window (otherwise it is
the user seeking far away, not a stop).

It is kept across passes because it is a property of the host audio engine (render cache /
output buffers) and does not change with a playback session; a new playback reuses it
directly and the next stop recalibrates.

`pre_roll_window` is the last observed warm-up window width (frames); 0 means no window
evidence. It is also the sanity upper bound of `render_lead`: the host cannot render beyond
the cursor by more than the part it warmed up itself. It is updated when `kPlaying=0` and the
position advances (see `observe_input_block`).

### `pass_reason`

Why it must be recorded: `[capture] pass begin` used to report only run/pass/gap_ms/raw/local
and not "why". A disaster such as "reopened every 1.024 s" could then only be found in the
field by cutting the product into blocks and computing cross-correlation, and could not be
pinned directly on a gate (new epoch / seek / loop wrap / play rising edge).

### `pass_rewinds`

It fills the hole in `clock_rewinds`: that one carries `&& !new_pass` (see `playback.rs`),
and every re-anchor comes with `new_pass`, so 31 rewinds were never counted and the readings
looked perfectly healthy. Two ways of counting the same phenomenon will inevitably make one of
them lie.

### `pass_raw` / `pass_local` / `pass_frames`

Why moved into atomics: `[capture] pass begin` used to be a `log::debug!` on the **audio
thread**, which takes the global logger mutex, and the `speed` part also allocated via
`format!`. One unpredictable block on the realtime thread is a pop / dropout. Now the audio
thread only does a few stores and the host tick assembles the same line (see
`ExtensionOwner::report_capture_passes`).

### `feed_frames_total`

Why it must live in the geometry: `TransportSession` is rebuilt per block, while this
timeline has to survive across blocks (see `TapeCursor`). It counts in the **feed domain**;
project position is derived from it by `capture::project_mapping`, and the two share no
variable.

### `anchor_project_zero` (the project anchor group)

The **project anchor** of this feed stream (atomic form of `project_map::FeedAnchor`).

Why it lives in the geometry and not in `ExtensionOwner`: it belongs to **this feed stream**
and has the same lifetime as `feed_frames_total`: chosen once on the first block, read across
blocks, cleared by `reset_transport_session`. There are three streams, each with its own feed
stream, so each stores one.

Why not `Mutex<Option<FeedAnchor>>`: the reader is the audio callback, once per block. Five
atomic reads instead of a lock; locks on this path have already burned us once (see the
`FeedTimeline` notes).

### `anchor_absent`

Per stream because the three streams each have their own feed stream; a prefetch silent block
must not change the realtime stream's reading. The writer is the thread solving that block
(the audio thread) and the reader is the output arbitration of the same block: reads and
writes happen inside one block, so there is no cross-block stale window.

### `anchor_score` (content probe readings)

The latest content-probe reading of this feed stream (f32 bit pattern): the main candidate
correlation. Why in the geometry: the `feed begin` line reports `probe=0.997/0.121@720000`,
which only matters when `anchor_source == Content`. The three have the same lifetime:
computed once on the first block, read across blocks, cleared by `feed end`.

### `anchor_probe_logged`

A bitmap because one probe may give `silent` several times before settling, while each feed
stream should leave only one `silent` line and one final verdict line. Bucketing by verdict
neither spams repeats nor swallows "why it was not decided by content".

### `continuous_anchor` / `music_anchor`

Readings of `continuousTimeSamples` / `projectTimeMusic` at anchor time. The anchor is stored
rather than accumulating increments because both are **absolute** readings (relative to the
project start). Adding "the difference between this block and the previous one" onto the
counter counts the same time twice; measured, the position doubled when "position pinned +
continuous advances". With the anchor stored the position is always
`anchor + (continuous - continuous_anchor)` and never stacks with the counter.

### `counted_blocks`

It must stay separate from `position_source`: "the position is counted by us" and "which host
clock the position comes from" are two orthogonal facts. Mixed into one enum we got the round
24 `Carried` label that stuck to a whole session, and made "the host pinned the position once"
indistinguishable from "the host kept reporting the position".

### `activity_changed`

Why "content changed" and not "has signal": when stopped the host may keep delivering the same
non-zero content (FL Studio does). "Has signal" would judge a stop as playing; "content
changes" is the evidence that audio is **flowing**: the same content appearing repeatedly
means time did not advance.

### `was_stationary`

It is recorded separately because `unchanged_run` is cleared as soon as content changes, while
phase detection happens after that; to answer "did this block just move from still to flowing"
the conclusion has to be kept until then.

### `trailing_silent_frames`

The host may deliver 0.4 s of silence before content (VEGAS start window). If that silence is
not written into capture, the snapshot starts covering only at the content start and playback
has an in-block source switch at 0.4 s (a click). Capture needs only the frame count, not PCM:
it can synthesize equal-length silence at the start of the first segment and move the segment
start forward to the play start.

### `last_block_silent`

It does not take part in position advance; it is a diagnostic reading and a criterion for
"repeated delivery on stop": how many blocks inside the window are silent tells the shape of
the host's start window.

## `AnchorAbsence`

Why "unknown" has to be classified: "this block has no project position" has two completely
different meanings:

- **we have not computed it yet** (mapping table empty / being rebuilt / content matched but
  the table lacks that piece): a defect, should alarm;
- **by design** (this block is digital silence, or has only 128 frames): passing the host
  signal through is the only correct output, and not even the log should be a WARN.

Merged into one `Option::None`, the field sees only a string of WARNs that look like an old
defect: 1-4 `no project mapping` at the start of a render, which correspond exactly to "the
first 1088 frames are -102 dBFS digital silence". A reading shaped like a real defect makes
the next field session treat it as a regression.

`from_reason` is a mapping and not a second judgment: the probe already answered "why was it
not decided"; judging again would add a criterion that can drift. Both sides share one
vocabulary, so `silent` has one meaning in the logs.

`is_expected`: only two reasons, silence and too-short. Both leave "content location" nothing
to work with, and in both the output is silent anyway, so passthrough changes no sample. Every
other reason means **we should have known** where this block is but have no answer, which is
what needs a human look.

## `ACTIVITY_WINDOW_BLOCKS`

Why 8: the window decides two things at once, the sensitivity of the criterion (at least 1
changed block) and the **tail after a stop** (at most 8 blocks, about 170 ms at 1024/48k).
Larger makes it keep sounding "after it stopped"; smaller lets a single breath (a silent
block) turn "flowing" into "stopped".

## `ACTIVITY_MIN_CHANGES`

Why 1: when stopped the host repeats the **same** content (identical block to block), while
during real playback adjacent blocks are almost never identical. Requiring 2 would judge the
first block of playback as stopped and lose it (the user's "the first short stretch is not
recorded"). A single-block misjudgment costs one extra block (about 21 ms), the same order as
losing a block, and "better to record more" is the established direction of that round.

## `PRE_ROLL_CAP_SEC`

What it limits and what it does not: it limits only the accumulation of
`trailing_silent_frames` and the width of `start_window` (both are evidence that "this
playback just started"); it does **not** limit position advance. That discipline was violated
by the code before (the same constant was used as two position budgets), so non-realtime FX
preview got stuck at exactly 1.000 s. The VEGAS start window is about 0.66 s and 1 second
covers it; silence beyond 1 second is made up by the capture side's bookkeeping correction.

## `NO_POSITION`

Why not 0: Event at project 0, Track at project 0 and playing from 0 inside an Event are all
legal shapes. With 0 as the sentinel they would read as "unknown", the domain would jitter
between `Event{origin: 0}` and `Unknown`, and `provisional`, `event_max_local` and
`pick_event_origin` would all jitter with it.

## `NoPosition`

`AtomicI64::default()` is 0 and 0 is a legal position (Event/Track at project 0). Deriving
would read "never written" as `Some(0)`, so the first block would be misjudged as
`Event{origin: 0}`. A wrapper type with a sentinel initial value avoids that.

## `StreamGeometry::note_boundary`

Why not "dot product of tail and head": adjacent blocks do not overlap in time, and the
tail/head of continuous audio is not similar either. What can really be judged is the
**first-order difference at the boundary**: the next frame of a continuous signal should land
near the local slope of the previous frame, while a seek splices two unrelated waveforms hard
together. The probe only does 128 frames of local energy and one step difference; silence
returns Unknown.

## `StreamGeometry::flowing`

It is the **only** counter criterion. Previously the counter had to pass two budgets
(`advance_limit` / `activity_budget`) before it would advance, and the budgets cut continuous
audio at exactly 1.000 s. Once the criterion is back to facts, position advance has no limit
unrelated to the host.

Why silence also counts as flowing: real silence is the host delivering **all zeros**, a rest
(real time), while "the host re-delivers the same buffer with content" is a stall.
`unchanged_run` already separates them since it requires "block-for-block identical **and
non-zero**".

Why "stalled" has to be judged separately: when FL Studio stops, `kPlaying` is still 1 and the
content is identical block to block. Looking only at "has signal" would judge a stop as
playing and the counter would run on (measured 3.4 s).

## `ACTIVITY_FINGERPRINT_FRAMES`

Why a fixed length: the fingerprint answers "is this block a **repeated delivery** of the
previous one", and the shape of repeated delivery is the whole block being identical
(including the start). Taking a fixed-length prefix keeps **alternating block lengths** from
affecting the criterion: VEGAS block lengths alternate between 1200 and 848 (measured from
logs), and mixing the block length into the fingerprint would make the same content look "in
motion" and defeat repeat suppression.

Why 512 and not sampling: the old implementation took one point every 8 samples. For the
criterion "is the content really identical", sampling is **unsafe**: a signal whose period
divides the sampling stride exactly (the most common shape of a sustained note) would be
misjudged as still. 512 **contiguous** samples require the signal to repeat bit for bit at the
block boundary, which does not hold for any real audio.

## `block_fingerprint`

Merged because both need a pass over the whole block; separately that is two passes. After
merging, the net cost is lower than the old implementation (which also took two passes: one
sampled fingerprint, one silence check).

## `block_is_silent`

Only tests use it: the production path now gets the fingerprint and silence from one scan (see
`block_fingerprint`), and scanning again only to judge silence would be wasted work.

## `StreamBlock`

- `position` is no longer the "project position": the capture path has two domains (see
  `TapeCursor` and `project_map`). This one is "which frame this feed stream has reached";
  tape writes, loop splitting and I-3 continuity use it, while snapshot reads and the UI
  playhead read `project_position`.
- `project_position` must be separate from `position`: on a pinned feed stream they are
  **not equal** (clip at project 28.000 s, tape from 0). One shared variable is the whole
  cause of "first N seconds passthrough, only later does it sound".
- `counted` is separate from `position_source`: "the position is counted by us" and "which
  host clock it comes from" are orthogonal facts. When the counter advances the label stays
  `Project` (the starting point the host gave is indeed `Project`), only this block has no new
  host report. Mixed into one enum we got the `Carried` of round 24 that stuck to a whole
  session.
- `position_source` no longer means "is the position trustworthy": the position has a single
  clock (R1-R4 of `note_stream_geometry`), so this field only answers "which field the host
  used". It does **not** affect coverage, which only answers "did we copy this stretch of
  samples".
- `project_position_valid` is one separate bit: `NO_POSITION` is a legal comparable integer,
  and treating it as "unknown" by comparison would make the impossible case "project frame
  equals `i64::MIN`" part of the criterion. A boolean makes "I do not know where this stretch
  is in the project" an **explicit** state, and output falls back to passthrough on it.
- `anchor_absence` is carried all the way to `BlockEvidence` because output arbitration decides
  this log's level by it: "this block is silent" is by design, not a defect (see
  `AnchorAbsence`). Leaving it in the geometry for `capture_stage` to read would read the
  verdict of **another stream** or **another block**.

## `StreamTime`

Why `pub(crate)`: it appears in the parameters of `ExtensionOwner::note_block_trace`, and that
method is `pub(crate)` (the `vst3` audio callback calls it). A private type leaking into a
signature of wider visibility is the source of the `private_interfaces` warning; raising the
type to the same level is enough, the method need not be widened.

## `OUTPUT_DECLICK_FRAMES`

It is now the **default** width, no longer the only one. A switch between different sources
(passthrough to processed result) can only fade in, and 1.3 ms is enough to avoid a step;
whereas **two treatments of the same material** (raw tape and processed result) are highly
correlated and the right handling is a 20 ms equal-power crossfade, see
`OUTPUT_WIDE_CROSSFADE_FRAMES`.

## `DECLICK_HISTORY_FRAMES`

Why the buffer is wider than the default fade: to crossfade 20 ms the previous block's 20 ms
tail must be at hand. The buffer is opened at the maximum width and `fade_len` decides how wide
a particular fade is, so "64-frame fade-in" and "960-frame crossfade" share one state and the
audio thread still only writes atomics and never allocates.

## `OUTPUT_WIDE_CROSSFADE_FRAMES`

Why this pair is much wider: the two are **two treatments of the same material**: the raw tape
is the capture as is, the processed result is the vocoder output. They are highly correlated,
so an equal-power crossfade does **not** stack into two voices; and 1.3 ms only avoids a step,
not the audible "timbre jump". Part of the user's "random clicks during playback" was exactly
the moment a render finished 0.4-0.7 s after the start of playback and swapped Raw for
Processed.

## `OUTPUT_FIRST_BLOCK_FADE_FRAMES`

Why wider than `OUTPUT_DECLICK_FRAMES`: a seam fade has the "tail of the previous output" as its
old side, and 1.3 ms is enough to join two continuous signals; the first block has **no old
side at all** and 1.3 ms is still an audible jump. 5 ms is the tier that is "not heard as a
fade-in but enough to remove the step".

Why not 20 ms: real content follows right after the first block, and a 20 ms start fade would
be heard as "a bit muffled at the beginning".

## `Seam`

Why an enum and not a boolean: there used to be only "fade-in / crossfade", so "two treatments
of the same material" was forced into fade-in, which pulls the processed result from zero to
full within 1.3 ms and is still an audible jump.

`FirstBlock`: the old contract "output the true first block unchanged" was justified by
"fading in from zero would change the samples of the host passthrough". That holds only for
**passthrough** (the passthrough samples are what the host is playing, already continuous
itself). When the first block is **content we computed** (Raw / Processed), its starting phase
is arbitrary, and jumping from zero to the in-block waveform is a standard start-of-playback
click.

## `OutputDeclickState`

Per stream because prefetch and realtime blocks arrive alternately; a shared tail would let
one stream take the other's "previous block" as its own seam.

`fade_curve`: the weight also has to be in the state because a fade can continue across blocks,
and "two different sources" and "two renders of the same content" need **different** math.
Storing the conclusion makes every frame across blocks use the same curve.

`primed`: `primed_kind == 0` cannot express "never seen" because the encoded value of
`CaptureOutput::Untouched` **is 0**, and the output arbitration of an ARA instance is always
that. "Never seen" and "always seen 0" were then indistinguishable under the old criterion:
every block of an ARA instance would be taken as a "true first block".

`primed_kind`: why the kind and not a bool. A true first block has no "tail of the previous
output", and fading in from zero would change the samples of host passthrough / recording
monitoring (both tests and real behavior require the first block to be output unchanged). But
"the last playback ended on `Raw` and this round's first block is `Processed`" is still a
source switch and must be declicked, otherwise the user hears exactly "the click position is
not fixed". Only equal kinds allow the first block through unchanged.

## `LayeredProbeCell`

Why an atomic and not a local variable: the writer is in `snapshot.rs` (which only knows "which
frame belongs to the snapshot") and the reader is in `apply_output_declick` (which only knows
"what this block output"). A cross-module call lies between them, and the lifetime of that
buffer does not let us pass a closure out; one atomic cell per stream, reset per block, is the
minimal coupling.
