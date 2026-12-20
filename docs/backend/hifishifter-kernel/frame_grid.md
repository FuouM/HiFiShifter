# frame_grid.rs

Source: `backend/hifishifter-kernel/src/frame_grid.rs`

Project parameter frame grid: the single seconds ⇄ frames conversion point.

## The grid is point-sampled, not a set of cells

Frame `k` is the sample at `t = k · fp / 1000` seconds. When the renderer reads a curve it
uses `i0 = floor(t · 1000 / fp)` and `frac = t · 1000 / fp − i0` and interpolates linearly
between `i0` and `i0+1` (`renderer/utils.rs:20-29`, `renderer/common_params.rs:247-253`).
The answer to "which frame represents time t" is therefore the nearest frame, which is the
`round` in `frame_at_time`, not `floor`. `floor` gives "the frame not later than t", which is
systematically half a frame early.

## Why there must be exactly one conversion point

The write side (`pitch_analysis::schedule` assembling `pitch_orig`, `dyn_analysis` assembling
`dyn_orig`) and the read side (export envelopes, sub-track offsets, reference lines, renderer
slices) must not each carry their own rounding. Sooner or later one uses `floor` and the other
`round`. That is not "a few milliseconds off"; the whole curve shifts by one frame. The PIT
envelope exported to REAPER came out 5 ms late while the parameter editor's reference line
was correct, so the user saw "exported differs from the UI" without being able to tell which
frame was off.

Field case: with `clip.start_sec = 1.0026`, `1.0026 × 200 = 200.52`. Assembly wrote the clip's
frame 0 at project frame 201, while export read from project frame 200, so every value read
belonged to the previous clip frame.

## Two semantics, do not mix them

- Positioning (`frame_at_time` / `frame_count_for_length` / `clip_frame_window`): frame `k`
  is aligned to time `k · fp`. Writing data, reading data, slicing, reference lines and export
  all use it. A non-zero length occupies at least one frame (a clip start is always within
  half a frame of some frame).
- Cover (`frame_span_covering` / `clip_frame_cover`): asks "which frames intersect this time
  range"; `floor`/`ceil` is right here. Used for "is there a non-default value in this range"
  and "clear this range".

Using positioning to cover misses the trailing half frame; using cover to position shifts by
one frame. Both are correct; the bug is using one for the other's job.

## `frame_count_for_length`

Why not `ceil`: the assembly side writes `round(length)` frames (`clip_len_frames` in
`schedule.rs`). A reader using `ceil` reads one extra frame that belongs to the next clip (or
holds no data at all), which shows up as an unrelated extra point at the end of the exported
envelope.

Why a non-zero length occupies at least one frame: a clip start is always within half a frame
of some frame, and that frame is its first frame (the definition of `frame_at_time`). If a
`round` result of 0 were treated as "no frames", the clip would exist but its start frame
would not belong to it; the reader and the writer would both use 0 frames and the clip the
user clicked would get nothing (field case: a 4-sample very short region in ARA). So the rule
is: non-zero length means at least 1 frame; zero length means 0 frames.

## `clip_frame_cover`

Why "cover" alone is not enough: the cover end is computed as `ceil((s+L)·k)`, and `(s+L)` in
floating point is not equal to `s·k + L·k`. When the two ends are each half a frame off
(`round(s)` rounds up, `round(L)` does not), the cover end is one frame short of the
positioning end `round(s·k)+round(L·k)`. "Clear by cover" then leaves residue on the clip's
own last frame (the user sees "after moving, a short stretch of curve at the old position
cannot be deleted").

It is used for clearing or moving a parameter line: better to clear one frame too many than
leave residue.
