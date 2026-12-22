# recorder.rs

Source: `backend/hifishifter-capture/src/recorder.rs`

Audio-thread capture: writes the audio the host plays into fixed-length segments by **project
position**. The audio thread cannot allocate, cannot block and cannot take a lock contended with
the UI.

## Why fixed-length segments plus preallocated spare buffers

Capture naturally needs to "grow as it records", but any representation that appends to a `Vec`
reallocates on some block, a memory operation of unbounded duration inside the DAW's audio
callback. So the container is **fixed length**: a segment's planes have their final length at
allocation and only the integer `filled` moves. When a segment is full (or the host position
jumps) the audio thread seals it and takes a new one from the spare buffers. The spares are
allocated and refilled ahead of time by non-audio threads; when none can be taken, capture **stops
and records the reason**. It never blocks, never allocates and never overwrites sealed data.

## Why segments are cut where block starts stop being contiguous

`projectTimeSamples` is the only project position the SDK guarantees to be always valid (see
`audio_abi::ProcessContext`). It is monotonic within one continuous playback and the reading at the
block start is authoritative. So "previous block `[a,b)` and current block `[c,d)` are contiguous"
is just `c == b`, one integer comparison.

Why not `continuousTimeSamples`: all the SDK says about it is "project time, without loop". Whether
a host binds it or jumps it is implementation-defined, a blank cheque: on hosts that bind it there
would be **too few** cuts (a loop rewind would not cut and the overlap relation is lost), on hosts
that do not there would be **too many**. It is collected only as a diagnostic reading and takes no
part in decisions.

## Overlap semantics

Segments may overlap (host seek back, loop rewind). No merging happens here: merging is a
**timeline view** concern (`timeline.rs`) with the rule "later segments win". The audio thread only
writes each block exactly at the project position where it belongs.

## Material position is decided by playback, not by key press

A capture has two phases:

| Phase | Condition | What the audio thread does |
|---|---|---|
| **Standby** | armed but the host has not played yet | **writes nothing** |
| **Recording** | the host has played at least one block | writes by project position |

At the moment playback starts (the first block with `playing == true`) `Capture::anchor` is
recorded: the first frame of material is there. This is the most important semantics of the
module: when the user presses record and when the host plays are two independent events, and
"where does the material start" is decided only by the latter. Otherwise the same action (record
first, then play) would give two results depending on how quickly the user pressed; behaviour that
drifts with key timing is the hardest class of defect for users to understand.

Stopping playback does **not** end the capture: it only makes the material stop growing. The user
stops to listen and then records on, which is the same recording continuing. So blocks with
`playing == false` are always skipped, both those in standby and the "position pinned" blocks that
hosts keep sending after stopping (REAPER does exactly this).

## `LIMIT_WARNING_SEC`

It must be long enough for the user to **finish what they are doing** (finish the phrase, move
the cursor away) and short enough not to be read as constant noise. 10 s is 5 bars at 120 BPM,
covering most musical phrases.

## `DECLICK_FRAMES`

It must be done on the capture side: the samples at both ends of a hole are in the source PCM; once
fades are applied on the source, the processed result and the raw tape both hear the same smooth
boundary and the output layer need not guess where the seam is.

## `SEALED_HEADROOM`

The non-audio thread calls `drain_sealed` every tick, so normally 0-1 entries are in use; 4 leaves
jitter margin without making each segment change hold more memory (each entry is a `Vec` header of
a whole segment of PCM; the data is already in the spares).

## `ClosedReason`

`LimitReached` must be an **end** reason: the point of a limit is "do not exceed it", it must really
stop at the limit rather than note it and carry on. It is the only abort in this file triggered by a
**user setting**, hence the only one that needs an advance warning (see `Capture::limit_warning`).

`ClosedReason::is_notable`: `LimitReached` counts as "the user must know" because recording stopped
by itself and the cause is a value the user set; without saying so it can only be "it cut off while
recording". It is of the same kind as `NoSpare` (memory did not keep up): both are "not the user's
stop" and both must be attributable.

`ClosedReason::code`: explicit codes (not `as u8`) make "which number is which entry" part of the
contract, so inserting or reordering enum members cannot silently change numbers already written.

## `Segment`

- **Invariant:** once sealed, `span().len() == planes[ch].len()` and all planes have equal length.
  While active the plane length is **capacity** and `filled` is the valid length (truncated at
  sealing).
- `loop_start`: travels with the segment because one pass may be cut into several segments by
  capacity; projection needs to recognise them as the same lap so that "the last lap replaces the
  whole lap atomically" lands in one group. It does not affect audio, only projection grouping.
- `loop_end`: must be paired with the start; grouping by start alone would merge two recordings made
  at the same position after the user changed the loop length into one region. The end is part of
  the region identity. Old sidecars without it group by start and use `max(span.end)` within the
  group as the fallback end.
- `coverage`: the old implicit contract was "everything inside `span()` is ours", so the following
  four kinds of **zeros** all covered host audio at weight 1.0 although all of them mean "we did not
  get samples" rather than "recorded silence": (1) silent blocks the host sends in the start window;
  (2) a window bridged entirely with silence; (3) Gap holes from dropped blocks; (4) the seam after a
  loop rewind trims the tail. The user hears "music disappears, silence, hard start", a click. Only
  frames whose samples were really copied from a host block are registered; bridged frames, holes
  and pre-roll never are, so "we do not have it" falls back to host audio, which is exactly what
  really played during that time.
- `coverage` is a fixed inline array and not a `Vec` because it is written on the **audio thread**: a
  `Vec` push is an allocation, and `audio_boundary_tests` pins "the recording path must not allocate
  on the audio thread" with a counter. `COVERAGE_SLOTS = 8` is enough for all holes in one segment
  (8 s per segment, holes only come from dropped blocks and bridging, single digits when measured);
  on overflow `coverage_overrun` is set and the meaning degrades to "the whole segment counts as
  captured" (old behaviour): filter less rather than allocate.
- `_reservation`: the budget follows the segment instead of being held by the store: once sealed a
  segment no longer grows, so its reservation is fixed. Following the segment means dropping a
  segment returns the budget immediately and the store needs no parallel ledger.
- `is_silent` / `has_nonfinite`: an all-zero segment merges with neighbouring content in the
  timeline view and does not form its own clip; this saves memory and keeps "user recorded
  silence" distinguishable from "user did not record" in the UI.

## `COVERAGE_SLOTS`

A segment is 8 s; holes come only from dropped blocks and bridging, both single digits on normal
hosts. 8 gives enough margin without making `Segment` larger.

## `retain_before` / `retain_after` / `claim_whole_before`

- `retain_before`: `trim_active_tail_exact` (resync backward correction) and capacity sealing both
  shrink `filled`; coverage must shrink **at the same time**, otherwise the output side would treat
  already-trimmed content as really recorded frames. Scattered ranges are trimmed in place without
  allocation.
- `claim_whole_before` makes the **implicit** "empty table = the whole segment is ours" explicit
  (as `0..upto`) the first time it is split. Reason: `cover_range` with `len == 0` writes the first
  range directly as `coverage[0]`, so "the frames before it" turn from "whole segment captured" into
  "a hole". Measured, the first block of **every take** (the one lookbehind commits) became a 25 ms
  hole this way: at playback those 25 ms fell back to host audio and the source switched again at
  the boundary, the "click at start of playback" users had been reporting since round 3. The log
  reported it itself as an ERROR `FALSIFIED LEAD-IN` (`falsified_lead_in=1`, on every take). It is a
  separate step that must be called before `cover_range` (and not folded into it) because
  `cover_range` does not know `upto`, which only the caller knows ("how far it has already
  written"); any new write site automatically does the right thing by copying the two lines.

## `InputBlock`

`playing` must come with the audio: position, rate, samples and "is playing" are properties of the
**same block**, and capture needs all four. Without the playing flag standby and recording cannot be
told apart and "material starts at the frame where the host starts playing" cannot be guaranteed.

## `ProcessStream`

This is not a diagnostic field: the SDK explicitly lets the host switch between `kRealtime` and
`kPrefetch`, and the switch needs no `setupProcessing` (`ivstaudioprocessor.h:138-143`). The two
streams differ in `projectTimeSamples` cadence, block size and "is it heard right now"; squeezing
them into one `last_block_*` / `expected_next` would let one stream vouch for the other. Capture
and output must both keep state per stream.

## `TransportPhase`

`kPlaying` alone is not reliable: hosts may set it while stopped (FL Studio) or set it late on the
first block of playback (VEGAS/REAPER). The only criterion that holds across hosts is "is the
position advancing". `Resting` means the same block start already appeared: it is neither new
material nor a new output position.

## `PositionSource`

Only one tier is not "what the host said": `Project` / `Continuous` / `Music` / `Cycle` are all
coordinates the host gave directly in `ProcessContext`. In the start window a host may pin
`projectTimeSamples` at the start while already feeding time-adjacent samples with its own block
length; the only self-consistent conversion then is "advance by `frames` per block", done by R2 of
`StreamGeometry::note_stream_geometry` and **not going through this enum**.

Why there is no `Carried` tier any more: it used to mean two different things at once: (a) "the host
reading did not move and we counted the position from block lengths" (a true counter) and (b) "the
host reading moves but because an offset was latched, the label is still ours" (what the host
said). They are indistinguishable in readings, so `carried=` in the `[capture] clock` line was close
to 100% in any session: it proved neither that the host ever pinned the position nor that it did
not. Once the label sticks, every downstream criterion (1.5 s tolerance, latched offset) rests on
"we do not know whether this block was given by the host or counted by us". Now: **when the
position comes from the counter, `counted_blocks` counts separately and the label is always
`Project`**, two facts recorded apart so neither poses as the other.

It takes no part in coverage decisions: coverage answers only "did we copy these samples from a host
block". Round 23 once judged "the position was counted on by the plugin" as "the position is not
trustworthy" and excluded it from coverage, which declared a real recording a hole: the playback
side fell back to host audio (the first 0.658 s unaffected by the parameter line) and switched
source at the boundary, which is the click the user heard.

## `SubBlock` / `BlockSplit`

The SDK explicitly allows hosts not to cut blocks at the cycle boundary; the second half of a block
may already be the start of the next lap. Writing the whole block at its original position would
put that part after the loop end and leave a dangling tail.

## `BlockContext`

- `resync_limit_frames`: it is "the counter's authoritative range": `0` means the counter never
  counted anything in this pass (position always came from the host), so any difference can only be
  a real seek. Non-zero means "this stretch was counted by us and can be off by at most this much":
  the limit is a fact, not a constant.
- `advancing`: while stopped the host redelivers the same range (content **identical** per block);
  on a loop rewind the block start also returns to the same position but content keeps changing.
  Geometry alone cannot tell them apart: the former must be dropped, the latter must start a new
  segment.
- `resync`: during the start window the position is advanced by the counter; once the host resumes
  reporting, that reading is authoritative. The difference is not a seek but a bookkeeping
  correction: forward is bridged with silence, backward trims the over-counted tail, both
  **continue the same segment** and never cut a clip.
- `preceding_silent_frames`: the host may send 0.4 s of silence before content; when silent blocks
  are dropped early as `Resting`, the snapshot would only start covering at the content start and
  playback would make an in-block source switch at 0.4 s. With only the frame count, capture can
  synthesise equal silence at the segment head and move the segment start to the playback start
  (later superseded by T15: now only recorded).
- `counted`: a separate bit and not a value of `position_source` because "position counted by us"
  and "which host clock it came from" are **two orthogonal facts**; mixing them into one enum gives
  the `Carried` label of round 24 that stuck to a whole session.
- `discard_pre_roll`: `preceding_silent_frames` is zeroed on this block, but capture may already
  hold a leading value parked from stopped blocks. "This block's value is 0" cannot undo it, so
  discarding must be required explicitly.
- `raw_start`: `start` is the **effective position** (R2 bookkeeping may have advanced it); a domain
  switch needs the raw host reading to fix the event start.
- `BlockContext::realtime` carries `#[cfg(test)]` because the production path builds the fields one
  by one from `ProcessContext`; this convenience constructor has no production call site.

## Handover constants and `candidate_evidence`

- `HANDOVER_BLOCKS` is not 8: block length is decided by the host, and at 0.7 s blocks 8 blocks are
  5.6 s, during which a silent or wrong stream could hold capture for long. The block count is only
  a lower bound against single-block interleaving; the real magnitude is decided by `HANDOVER_SEC`.
- `candidate_evidence` puts recording/playing first because they are the host's direct declaration
  that "this block is real playback/recording"; position advance and non-silence are supporting
  evidence. Tuples compare lexicographically, so later items only matter when all earlier ones are
  equal.

## `Pending`

One per stream: a candidate first block must be parked before election, and two streams sharing one
`pending` would let the later stream overwrite the earlier one. Spare buffers are allocated once in
`start()` and the audio thread only changes `filled`.

## `CaptureOutcome`

- `NotPlaying`: standby (not played yet) and pause after recording (user pressed pause) both land
  here; their **action** is the same (write nothing) and they differ only in the status reading,
  answered by `Capture::is_started`. Splitting into two enum values would make callers write two
  branches for one thing.
- `Repeated` is not `NotPlaying`: both "did not write", but for different reasons. `NotPlaying`
  means the host is not playing; `Repeated` means the host is playing (or prefetching) and redelivers
  the same block. Diagnostics must separate them or "why is there duplicate content at the start"
  cannot be attributed.

## `CaptureDiagnostics` / `Capture` fields

- `bridged_window_blocks`: counted apart from `resync_bridged_frames`, which are different things:
  the latter is "bookkeeping off by a little", the former "none of the blocks in the window
  survived". It should be 0 once T1 works; > 0 means there is still a leak in the park/commit chain,
  but T2 guarantees the timeline stays unbroken.
- `counted_blocks` / `counted_frames` (the I-3 reading): in the start window the host pins
  `projectTimeSamples` and we advance position by block length. Those frames **are** our material
  (see `Segment::coverage`), but "the position was counted by us" must be observable: it is the only
  evidence of whether the host clock offset latch works, and the first number to look at when
  hunting "why does the position jump".
- `rebases` / `rebased_frames`: the only evidence of "the host changed its time base". Seeing
  `rebases=1 rebased_frames=31568` in a field log means the discontinuity of that Event-level FX
  was recognised correctly as a misplacement (whole-segment shift) and not cut into two segments.
- `pendings` (lookbehind): hosts may deliver the first block of playback before `kPlaying` rises (ASIO
  Guard / anticipative FX / pre-roll). Judging only by `kPlaying` loses that block, while writing on
  any position advance would record "a block seeked to while stopped". Park one block and commit
  only when the next one is **contiguous**, which satisfies both.
- `window_anchor`: the earliest bookkeeping position parked in the start window. `pending` is
  dropped for "the next block is not contiguous" or "another stream took the slot", and the moment
  of dropping is exactly when the resync fallback needs the anchor most. Remembering the earliest
  position separately makes the fallback independent of `pending` surviving. It is cleared when the
  first block is really written (`expected_next` has taken over).
- `window_pending_frames`: when the window is wholly unwritten the fallback must bridge silence from
  the anchor. The bridgeable span cannot be pulled from `MAX_BRIDGE_SEC` out of thin air (a real
  seek takes the same branch); this count answers "how many frames did we see but not write", pinning
  the bridge limit on facts.
- `window_rolled`: parking happens in two completely different situations: (1) the host sits at the
  cursor and resends one block (the user pressed record first and play later): those frames are
  **not** playback time and must never be bridged; (2) in the start window the host pins the
  position but the phase is `Rolling` (content flows by block length): those frames are real
  playback time and must be filled in afterwards. The only difference between them is this flag.
  Without it `the_first_frame_follows_the_host_not_the_button` would bridge the position where the
  host stood when record was pressed into the material.
- `block_preceding_silent` / `block_position_source` / `block_counted`: fields and not parameters
  because `write_block` already has 9-10 parameters and these are properties of the **current
  block**, same source, same lifetime and same writing style as `resync`; all three are set
  together in `on_block_with_context`.
- `take_pre_roll`: leading-silence frames of the **first segment of the whole take**, a one-shot
  segment property and not "the value of the block that becomes the head": lookbehind parks the
  first block and commits it with the **second** block, at which moment `active` already exists and
  `started` is already true, so `write_block`'s `first_segment` is always false (round 15's T1 was
  therefore lost entirely on the production path). Leading silence belongs to "the first segment of
  the whole take", irrespective of "which call created the segment", so it is consumed by
  `Capture::commit_pending` and `write_block`'s fallback branch together, and `take_pre_roll_taken`
  guarantees it takes effect only once.
- `elected`/`candidates`: per-stream candidate readings for election and handover.
- `pre_roll_frames` and the diagnostic counters are kept after promote: right after recording ends is
  when the user most needs "how much pre-roll was lost / how many lookbehind blocks were added";
  `*capture = default()` would clear these readings and diagnostics could only be read **during**
  recording.

## `Capture` methods

- `limit_warning`: the limit **stops by itself** when reached and that is a value the user set;
  without a warning the user can only see "it cut off while recording". The warning must come before
  the limit and must be given by the backend (only it knows how many frames were captured).
- `covered_range` (union): a union, not "first segment start .. last written position": after a seek
  back or loop rewind later segments lie earlier and the "last written position" falls to the left
  of the start, so a band computed from interval endpoints would shrink or even flip. The UI wants
  "which places have I recorded", and the union answers that.
- `covered_runs` (list): when the host seeks to 30 s and keeps recording, the union is "one
  continuous 0 s to 33 s stretch" while the 30 s in between recorded nothing, so a band drawn from it
  would lie ("I recorded everything" while the playback of that stretch is empty). Only a list can
  express "which places were recorded". Merging is done here and not in the frontend: runs come from
  segments (8 s fixed containers) and adjacent segments touching end to end is normal; unmerged, one
  40 s recording is five segments and the UI would draw five bands with anti-aliasing seams. The rule
  is the same as "adjacent merges" in `timeline::project`. A cap exists because the list crosses IPC
  every 200 ms and, with very many jumps, can grow to hundreds of entries whose 1 ms seams are
  invisible on screen. Above the cap the **smallest gap** is merged repeatedly: what is lost is "a
  tiny gap here", what is kept is "a large stretch was not recorded", which is what the user needs to
  see.
- `begin_transport_pass`: clearing only `expected_next` is not enough: the previous pass's active
  segment still exists and, if not cleared, the first block of the next start would be treated as
  "a continuation of the previous block" and overwrite-written, sounding like the previous pass's
  tail. So the active segment is sealed and all cross-pass bookkeeping is cleared; later segments of
  the same take are overlaid by the timeline's "later wins" rule. The loop identity must be cleared
  because a new pass's loop identity is decided only by the new pass's metadata / rewind; inheriting
  it would merge two different loop recordings into one region. The previous pass's candidate blocks
  must be voided as a batch: their positions belong to the previous pass, and being promoted by
  `commit_pending` in the new epoch would add a piece of old-position material at the head of the new
  take. Only ready/key/stream are cleared; preallocated buffers stay (the audio thread cannot
  allocate).
- `add_spare`: refilled on demand rather than reserving a large batch: reserving N is reserving
  N x 8 s of memory while most recordings only use one or two. On-demand refilling lets memory follow
  the real recording length while the audio thread always has one available.
- `drain_sealed`: restores capacity here because `mem::take` swaps `sealed` for a **zero-capacity**
  `Vec`, so the audio thread's next `sealed.push` would allocate, on every segment change (every
  8 s). Preparing capacity on the non-audio thread makes the push land in existing capacity.
- `finish`: `pending` is dropped because it is only a candidate first block "not yet proven by the
  next block"; when the user presses stop, a block without evidence cannot count as material (a
  mistaken press would produce a ghost take).
- `on_block_with_flow`: `flow` cannot directly mean "write": a position advance may be a start of
  playback, or a playhead drag while stopped. Weak evidence parks one block first and the next
  contiguous block commits it (lookbehind).
- `on_block_with_context`: this function only does three things: clamp pre-roll, update **this
  stream's** candidate, and decide election/handover; the real lookbehind and writing live in
  `capture_elected`, so "which stream feeds" and "how to write this block" do not pollute each other
  in one if tree.
- `on_block_with_context` details: a late block from an old epoch must be rejected (bypass replay /
  prefetch may bring a previous take's block here; writing it would add material at an old position
  to the head of the new take). A zero-frame block while playing means "start": it produces no
  material but moves the state from standby to recording, so negative-time clamping must not swallow
  that semantics. An invalid position is **discarded** rather than treated as 0: writing a block at
  project position 0 would **pollute** the timeline (the user would hear that piece at the head);
  discarding loses only that block and is counted. Negative time must be clamped here:
  `projectTimeSamples < 0` is host pre-roll (Cubase's ASIO Guard / PDC gives negative positions);
  the project timeline starts at 0 and the negative part is inaudible; stored as is in a segment,
  projection would produce a clip with a negative start and the render side clamps the window start
  to 0 **without** shifting the source window, so the whole content would shift forward by one
  pre-roll. Clamping, with the source offset skipping the same number of frames, is the only correct
  alignment.
- Stopped and not in the bounded start window (`kPlaying=0`): the position must freeze and not a
  single sample is written; this is the shared gate of the two problems "after stopping the cursor
  keeps going" and "repeated starts chain into the previous pass". Lookbehind still works there:
  when `kPlaying` lags, the first block must be parked first and the next contiguous block proves
  "this really is playing"; parking writes no material and does not advance position.
- `Resting` must be stopped before candidate/election/write: a repeated block start is neither new
  material nor can it vouch for the other stream. A rising edge is the exception: the real first
  block of playback may have the same geometry as a stopped block.
- `try_elect`: evidence order is offline (explicit) > recording > playing > position really
  advancing > non-silent. Non-silence alone cannot win: a real silent performance by the user must
  also be recordable.
- `should_handover`: `kRecording` is strong evidence (the real input on a recording track is on the
  realtime path; taking over late would lose the first block being recorded). Other evidence demands
  "block count floor + frame threshold" so that long-block hosts do not degrade to waiting seconds by
  block count.
- `switch_to`: four rules at handover: (1) when the new stream continues the current timeline, **do
  not seal** (one playback pass must not be cut into two segments by a stream switch); (2) only a
  real jump seals; (3) the first block the new stream parked before election is committed when it is
  contiguous with or half-overlaps the current block; (4) other streams' candidates are always
  discarded. When the new stream covers a range that active already wrote (or joins exactly at its
  end) it is the same pass: `pending` only overlaps with active and dropping it is safer than writing
  the repeated content again.
- `capture_elected`: geometry and evidence are separate parameters because `start`/`frames`/`skip`/
  `rate` always appear together (together they say "which part this block writes") and the eight
  fields of `BlockEvidence` are always the same batch of facts. With two parameters the signature is
  five (self / stream / block / geom / evidence), and adding an evidence field no longer requires
  changing four call sites.
- The time-base switch shifts the whole take into the new domain and must come **before** the
  continuity test of `expected_next`, otherwise a domain switch would be misread as a huge
  Gap/Backward and cut into two segments. It must be atomic with the pruning: shifting without
  trimming leaves the absolute-domain pre-roll at the head of the take as a false prefix that is not
  continuous with the body (field case: a 0.68 s + 67.7 ms hole).
- Leading silence uses `max` and not overwrite: the content block reads the full span (the silence
  accumulated before it) and the contiguous block right after reads 0; overwriting would erase the
  span already observed. Non-decreasing also guarantees that "a rising edge long after stopping" (the
  upper layer passes 0) is not polluted by an old value.
- `stash_pending`: leading-silence evidence goes with **the parked block**: the parked block is the
  candidate that will be committed as the segment head and the committing block (the next one) reads
  0. The slot may be held by another stream (offline and realtime share slot 0): clearing it first
  avoids passing its content off as the current stream's candidate. Frames copied here are "ours",
  the same rule as `write_block`: only samples really copied from the host count as recorded. This
  used to copy samples without registering coverage, so when `commit_pending` made pending active,
  `coverage_len == 0` (= the whole segment counts as captured) and the next `write_block`'s
  `cover_range` overwrote the sentinel with a single range, turning the first block's 1200 frames
  into a hole.
- `commit_pending`: the bookkeeping end is computed from the **content** first: leading silence only
  extends the coverage range of a segment and does not advance playback bookkeeping;
  `expected_next` / `captured_frames` / `last_written` must stay in the content domain, otherwise the
  continuity test and redelivery test of the next block shift as a whole. The first segment of the
  take gets its leading-silence reading here because the lookbehind commit is the moment the first
  segment is stood up, and the later `write_block` sees `active` already existing with
  `first_segment` always false.
- **T15: leading silence is only recorded, never prepended.** The old approach inserted N zero frames
  at the segment head and moved `origin` forward by N (`plane.copy_within` + `fill`). It assumed that
  "in this unrecorded window the material was silent anyway", which only holds when the user starts
  from silence. When starting in the middle of a waveform those N frames hold **music with content**,
  and then: the snapshot's coverage is widened to before the playback start while the range inside
  coverage is **pure zero**; the render side's coverage weight inside the range is always 1.0
  (`edge_weight` in `snapshot.rs`) so that zero stretch is output at **full scale** and covers the
  host audio entirely; and right after it comes the first content frame, a hard start without fade.
  The user hears "music disappears, 0.4 s silence, click". The correct approach expresses "we did not
  record it" truthfully as **not covered**: the segment still starts at the content start, that span
  plays the host audio as usual (`copy_block_layered_at` falls back to the input outside the coverage
  range). `take_pre_roll` stays as a **diagnostic reading** (`pre_roll_frames`) and no longer changes
  geometry.
- `overwrite_range`: during stop / pre-roll the host may first send a block of the same geometry
  (written as material) and at the real start send a first block with the same geometry but different
  content. A geometry-based de-duplication would drop the real first block as a repeat; on a rising
  edge it is overwritten instead, meaning "this pass has really started". The overwrite does not add
  `captured_frames` and does not change `expected_next`; the target must lie entirely inside active's
  written range, and when it lies in a sealed segment it returns false (the caller degrades to
  `Repeated`). T1: the overwrite is also "samples really copied": that range becomes really recorded
  content and must be merged into coverage. The sentinel is converted first: `len == 0` means "the
  whole segment counts as captured", and calling `cover_range` directly would cover it into a single
  range so that `0..offset` turns from "recorded" into "a hole".
- `note_loop_identity_from_backward_jump`: only `origin == start` counts because the loop rewind
  characteristic is **going back to the beginning of the same lap**; jumping to any position in the
  middle of a range is a user seek and not a new lap. On a hit, `[origin, span().end)` of the
  segment covering that start becomes the region identity: it is the real geometry we already
  recorded, not a guessed loop length. When an identity already exists a re-check is still needed:
  the region inferred for the last lap may be over, and when the user later goes back to somewhere
  outside the region it must not keep inheriting the old region, otherwise two unrelated recordings
  would be merged into one loop group.
- A forward jump (seek elsewhere) leaves the current loop pass: later segments cannot inherit
  `loop_start`, otherwise projection would wrongly merge non-loop content into a loop group. Small
  jumps do not count: in the start window the host pins the position and on resuming may leave a
  block-sized gap (the rounding difference between the end our plugin counted by block length and the
  host's real position). That is not "jumped elsewhere" but bookkeeping error; clearing the loop
  identity by it would split one lap into two groups.
- `trim_active_tail_to`: trims only from the **start of the last written block**: earlier blocks are
  definitely valid content of the previous lap and must not be deleted just because the new lap starts
  at an earlier position. The cost is losing at most one block of valid audio before the rewind point;
  in return the misaligned start of the next lap is not left after the loop end.
- `trim_active_tail_exact`: not `trim_active_tail_to` because that function only trims from "the last
  written block start", to keep valid content before a loop rewind. On a resync backward correction
  the whole over-counted span was pushed out by us from block length counting and the host told us the
  real position is earlier, so it must trim exactly to `new_start`. T13: fade out a short stretch
  before the boundary, then trim. Forward correction (`bridge_silence`) always had
  `fade_active_tail_out(DECLICK_FRAMES)` paired with the next block's fade-in; backward correction
  used to only `truncate`, so the last retained frame was full scale while the next block fades in
  from zero: the boundary is a "full scale to zero" step baked as is into the snapshot and reproduced
  faithfully at playback. The fade lives in this function rather than at the call site so that
  "trimming is always accompanied by fading" is an invariant. T1: trimmed frames are no longer
  "recorded"; coverage and `filled` must shrink together, otherwise the output side would output
  already-trimmed content as really recorded frames.
- `rebase_take`: the only correct action on an Event FX domain switch: the audio is continuous, only
  the ruler is changed. Missing any of these would become Gap/Backward at the next continuity test:
  segment origins of sealed / active / pending; the pending de-dup key (the old key equals the old
  start, and the next block would be misjudged as a repeat and dropped); candidate readings (election
  / handover use `last_end` for continuity); `last_written` / `window_anchor` / `current_loop_start` /
  `expected_next`. When the first block is still in lookbehind, active/sealed are both empty but
  pending carries the sample rate; without it the rebase would be misjudged as "not started yet".
  Empty segments must be deleted: shifting may trim a whole segment (`filled = 0`), the sidecar would
  write it as a ghost segment with `frames=0` and the projection would get a zero-length clip. The
  next `write_block` must continue from the sealed segment's end, otherwise it would use 0 as the
  segment origin and write the confirmation block at the take head (a preview confirmation hits this).
- `prune_before`: must be done together with `rebase_take`, which only shifts. In VEGAS Event FX the
  absolute-domain pre-roll block lands at `0..32768` after shifting while the first relative-domain
  block is at `36016`; the 3248 frames in between are empty. Shifting without trimming leaves 0.68 s
  of false content plus a hole at the take head. Rules: `end == limit` adjacent, keep (the pre-roll of
  an Event playing from its start belongs to the body); `end < limit` discontinuous prefix, drop the
  whole segment; `origin < limit < end` trim the head to `limit`; otherwise keep. Preallocated
  buffers must not be freed (the next block keeps using them; only the content is cleared). Leading
  silence must be recomputed: the part trimmed/dropped was exactly the take's first segment, so its
  pre-roll no longer belongs to this take; the new first segment (the first relative block) brings a
  new leading value itself.
- `begin_segment_at`: when the start window wrote nothing, `expected_next` is `None` while the host
  position has already jumped to the window end. The segment origin must first be set at the **window
  start** for bridging to make sense; otherwise `bridge_silence` would start the segment at
  `expected_next.unwrap_or(0)` and also write silence before the window start. Once the segment
  stands, the window anchor / parked span have done their job; keeping them would let a later
  `expected_next == None` (stream handover) bridge silence from an anchor long gone. The segment
  starts from the window anchor and already bridged the pre-start silence, so leading silence is not
  added again.
- `advance_without_samples` (T2): **only advances bookkeeping and writes no samples**: the span of the
  start window we did not record. The old implementation did `fill(0.0)` here, so "we did not get
  samples" was written as "we recorded silence" and covered host audio at coverage weight 1.0: the
  user heard "music disappears, 0.4-0.66 s of silence, content starts hard", a click, and its length
  floated with how many blocks the host sent in the pinned window. Geometry still advances as usual:
  `filled` / `expected_next` must stay or all later frames' positions would be wrong. It is only that
  these frames **do not enter coverage**, so the output side falls back to host audio, which is exactly
  what really played during that time. Bridged frames count in `captured_frames` (part of the take)
  and in `resync_bridged_frames` (diagnostic). The piece is still zeroed: the next content may not fill
  the whole piece, and stale old samples cannot be read any more once excluded from coverage, but if
  a range were registered by mistake the leftover would be random pops; zeroing makes both "not
  covered" and "not written" unable to turn into sound.
- `write_block` half-overlap: at a handover two streams often give blocks that overlap end to end
  (prefetch has laid down to `P+N`, realtime starts at `P+N-M`). Treating the whole block as
  `Backward` and starting a new segment would write the same content twice; trimming the already
  recorded prefix and writing only the added part is "a continuation of the same pass". A block that
  falls entirely in the recorded range is either redelivery of the same range by the host (skip) or a
  real loop rewind / seek (new segment, later wins). Piece 1 of a loop split is an intentional move,
  so this whole test is skipped and a new segment is opened directly as Backward.
- **Resync correction is not a seek.** In the start window the position we advanced ourselves and the
  position after the host recovers may differ by a small amount. Forward is bridged with silence (what
  is missing is exactly real playing silence) and backward trims the over-counted tail; both continue
  the same segment, because a bookkeeping error must not cut the take into two clips. The criterion
  has one condition only: the difference lies within what the counter may have missed.
  `resync_limit_frames` is given as **fact** by `StreamGeometry` (frames the counter advanced in this
  pass + this block); when it is 0 the position always came from the host, so any difference can only
  be a real seek (no correction). There used to be a side evidence "just now still in a pinned range"
  (`pinned_recent`), a patch for the blind spot that in a pinned window without a rising edge
  `last_source` stays `Project`; now position and source are accounted separately (`counted`), the
  blind spot itself is gone and so is the need for the side evidence.
- **The start window wrote nothing at all** (fallback branch): blocks in the window were parked by
  `stash_pending` and then `discard_pending`ed one by one because the continuity criterion failed, and
  `expected_next` always stayed `None`. When the host position recovers, the `SegmentLoss::First`
  below would open a new segment **from `start`**, losing the whole 0.66 s of window content, which
  appears on the timeline as "breaks at 0.66 s". The fallback anchors on the bookkeeping position of
  the parked block (which records the window **start**): the stretch from it to `start` really was
  played, so it is filled with silence and the clip starts at the window start with the content
  position correct. Why this branch no longer requires `resync`: `resync` is computed from **stream
  level** position evidence (`last_source` in Continuous/Music or the counter advanced). When the host
  pins the position in the start window and position regress was never enabled, `last_source` stays
  `Project`, so exactly the shape that needs the fallback most (window wholly unwritten) never got
  `resync` and the fallback code never ran. Switching the criterion to **this capture's own state**
  (not one segment written) makes it independent of whether the host provides regress evidence. Why a
  real seek is still not bridged into silence: only when both `last_written` and `active` are empty
  (this take has not written anything) is it allowed; once any block has been written a seek still goes
  to `SegmentLoss::First` below and starts another segment. The bridgeable limit is
  `window_pending_frames + this block`: with `resync` false `resync_limit_frames` is 0 (default
  context) and leaving only `.max(64)` would keep the 0.66 s window out; the truly bridgeable span is
  the number of frames we **saw but did not write**, a fact rather than a constant.
- Loop rewind with a backward position: start a **new segment** and do not drop. Loop recording is one
  of the main uses of this feature: the user lets the host loop, sings a lap, then another. Every lap
  is **new content**, and dropping the second lap would throw away the take the user just sang. After
  starting a new segment overlap is resolved by the timeline view with "later wins" (`timeline.rs`),
  keeping the last lap by default, which is the default semantics of Melodyne-style Capture.
- Conservative rewind inference without cycle metadata: when the host does not give `cycleStartMusic`,
  rewinding to **the start of some existing segment** is the only checkable evidence of "another
  lap of the same loop region". Only that shape is recognised: jumps elsewhere (including going back
  to a new position) are never inferred, keeping multiple clips.
- Leading silence belongs only to the first segment of the whole take (the capture start may be later
  than the playback start: the host sends 0.4 s of silence first and only enters Rolling when content
  appears). That silence has no PCM to write but its **frame count** is real playback time. Later
  segments never look back (a capacity split, loop rewind or seek must not add the head silence again).
- An oversized block is only truncated and counted: the capacity is 8 s and a single host block is
  normally <= 6 s; exceeding it means the host behaves abnormally. Truncating loses only the excess,
  while dropping the whole block would leave a hole.
- T1: only frames really copied from host samples count as "recorded". The criterion is "plane is
  available **and** samples were really copied", not "frame count is positive": (a) the host flagged
  silent, or the plane is shorter than the declared frame count: no samples at all, and surely not
  counted as recorded; (b) in the start window the host sends **real audio but that time belongs to
  the window**: that is handled by `advance_without_samples` above, which does not register coverage.
  Only "a declared plane with samples copied" merges this span into coverage; everything else falls
  back to host audio. For a missing channel / host-flagged silent / plane shorter than declared,
  zeros are written: skipping the write would leave **the residue of the previous use** in the buffer,
  which sounds like random pops and cannot be attributed at all.
- A fade-in at the head of the first block after bridging/trimming pairs with the fade-out before
  bridging so the seam has no step. It is not done after a rebase because a rebase keeps **continuous
  audio**: the previous frame and this one already join, and a second fade-in would be a gratuitous
  dip.
- The limit is judged on the audio thread because only here is "how many frames have been captured"
  known and the criterion is a single integer comparison; moving it to a non-audio thread would lag by
  one block, while the whole point of a limit is **not to exceed** it.

## `BlockGeometry` / `BlockEvidence`

`BlockGeometry` is not a reuse of `render::extension::BlockEvidence` for the same reason as below:
that struct serves output arbitration and has far more fields. These four values (start / frames /
skip / rate) always appear together in the recorder: together they describe "which part this block
writes", and splitting them into four positional parameters would only make call sites check the order
over and over (a wrong `start, frames, skip, rate` order raises no error and only records misaligned
content).

`BlockEvidence` is not a reuse of `render::extension::BlockEvidence`: that struct serves output
arbitration, with a dozen fields (position, split, gating conclusions) of which the recorder uses
only 8. Passing the whole struct would mean that every time "one more piece of evidence is added for
the recorder" one must first be added to output arbitration, forcing two concerns to evolve in
lockstep. So this is an **explicit subset**, picked by the caller out of `BlockContext` /
`BlockEvidence` (see the two construction points in `on_block_with_context`), with fields
corresponding one to one.

## `seal` / `block_has_signal`

- `seal`: `truncate` can be done on the audio thread because for `f32` it only changes the length
  field: no free, no allocation, no moving of data.
- `block_has_signal`: scanning the whole block is fine because it is one sequential read on the audio
  thread, of the same order as the copy that follows; and "which stream has real input" is the key to
  deciding that a silent ASIO Guard stream cannot override prefetch content. Any channel with a
  non-zero sample counts as signal; NaN/Inf are treated as "has content" (they go through the later
  discard rules).
