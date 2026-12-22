# anchor_probe.rs

Source: `backend/hifishifter-capture/src/anchor_probe.rs`

Answers "where in the project is this block?" using the material itself.

## Why this module exists

The capture path has a luxury other plugins do not: the **dry material is in our hands**.

- What recording captured is the dry signal the host fed in (`CapturePcm`).
- Preview and Render As feed in **the same dry signal** (same track, same content, only the
  position differs).

So "where in the project is this block" is a **measurable quantity**: compare the fed block
point by point with the material, and the position that matches is the answer. The criterion
is normalised cross-correlation, the same thing `align_to_source` in
`scripts/audit/render-repeat-check.py` does; that script compares products offline, this
module compares input on the audio thread.

## Why it is here and not in `project_map`

`project_map` answers "where does feed-domain frame N land in the project by the **position
rule**". It has only one reading available (the position the host reports), and in Render As
that reading is the previous playhead. This module answers "where does feed-domain frame N
land by **content**". Both produce the same type (`FeedAnchor`) but the evidence differs
completely, so they must be two functions with two logs.

## One coordinate system only

`offset` **is the project frame**: the project frame of feed frame 0. `TapeEnvelope::origin`
is already `PlaybackSnapshot::origin_sample`, so a "material domain" does not exist in this
module.

## Audio-thread discipline

`locate` does no allocation, no locking and no logging. It reads only the envelope and sample
planes in one `Arc`, accumulates intermediate results in fixed-size arrays, and caps the total
multiply-add count at `PROBE_OPS`. When over budget it honestly answers `Undecided(Busy)` and
the caller falls back to the position rule.

## `HOP_FRAMES`

It must be **strictly smaller** than the host's smallest block length (VEGAS measured
848/960/1200). Otherwise a block cannot fold into two cells and the envelope does not exist:
round 7 section 6 made the probe "never run" with a hop of 1024. 64 frames = 1.33 ms at
48 kHz, coarse enough for a rough search and still leaves a definite window for the
sample-level refinement.

## `PROBE_MIN_FRAMES`

Host block lengths 848/960/1200 are all above 512, and 512 frames still yield 8 envelope
cells (enough to tell "matched" from "not matched"). Using 4096 (the round 7 value) made the
condition never true.

## `PROBE_MIN_RMS`

Silence needs its own outcome: a silent block is silent under any anchor, so it is no
evidence that "this chance was used". See `ProbeReason::Silent`.

## `TapeSamples`

The envelope lives in `hifishifter-capture`, while the samples live in the format shell's
`PlaybackSnapshot` (which also manages reader counts and budget). The only common language
between them is "origin + two planes + coverage table".

## `TapeEnvelope`

RMS rather than spectrum: an envelope is insensitive to gain, phase and slight resampling
differences, but extremely sensitive to "the content differs", which is the resolution
"position" needs. A spectrum would cost 20 times more computation and buy only the
non-existent scenario "the same content was equalised".

### `TapeEnvelope::live`

Holes are where there is no material, and "no material" must never be treated as "content is
silent": that would let the probe give a self-consistent but wrong offset inside a hole.
Precomputing one bit per cell leaves a single array index on the audio thread.

## `TapeProbe`

The envelope is computed from the samples. Publishing them in two steps (samples then
envelope, or the reverse) would open a window where the envelope says A and the samples say
B, and an offset computed in that window is **self-consistent but wrong**, much worse than no
offset. So both sit in one `Arc` and swap with one pointer change.

## `locate`

`hypotheses` are the two already-known answers (clip start, host-reported position). These
two shapes cover all historical field cases (the section 1.4 preview, the section 1.3 first
render), and each needs only one O(block) comparison. **Verify the two known answers first,
then look for a third.**

NaN counts as "no signal": `peak` is a root of a sum of squares and should never be NaN, but
if it is, every comparison is false, and treating it as "has signal" would make every later
decision meaningless.

### Sample-level check is the criterion

A 960-frame block folds into only 15 RMS cells, and the correlation coefficient of 15 random
numbers has a standard deviation of about 0.26. Among thousands of candidates a score as
"high-looking" as 0.80 will almost certainly occur once. This was observed: with a 1 s hole
cut out of the material and the block taken from inside the hole, the cell-level criterion
gave 0.85 and treated it as the conclusion. 960 sample points bring the standard deviation to
0.03, and the same position scores only 0.05. **Cell-level nominates, sample-level decides.**

### Undecided still reports the best match

The `verdict=undecided` line must be able to drive field tuning: without an offset and a
score, thresholds can only be guessed.

## `Candidates::push`

Only the **same** cell is deduplicated. +-1 cell is a different candidate: the sample-level
score is extremely sensitive to a 64-frame shift (the correlation falls straight to 0), so
"neighbouring cells are the same anyway" is wrong here.

## `Ranking`

Neighbouring cells give neighbours of the same content: they are different roundings of one
answer, not "a second place also looks similar". Counting them as the runner-up would make
the margin always 0 and every material would be judged Ambiguous. Hence best and runner-up
must be at least one block length apart.

## `normalized`

The mean is subtracted because material and input may differ by a DC offset (different host
input chains), and a DC offset is a constant on an RMS envelope. Without subtracting the
mean it would lift every candidate's score together and the margin would collapse.

A constant envelope scores 0, not 1: it says nothing about position, and every offset would
"match" equally.
