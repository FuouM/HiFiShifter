# loopSnap.ts

Source: `frontend/src/utils/loopSnap.ts`

Snapping utilities for Loop (looping source) / content boundaries.

## The unified definition of a loop cycle

The engine's mapping of Clip content (consistent with rendering / mixing / the engine):

- Forward, Loop: s(t) = floor_mod(source_start + t·rate, D)
- Reverse, Loop: s(t) = floor_mod(min(source_end, D) − t·rate, D)
- Non-Loop: s(t) = source_start ± t·r (no wrapping; s ∉ [0, D) is silence, including the "tail silence" produced by extending the right edge and the leading silence of REAPER's left extension)

where D = total duration of the source media.

"Cycle position" = the phase points that the media boundaries (s=0 and s=D) project onto the timeline:

- Loop: repeats every period D/rate → an infinite arithmetic family of candidates;
- Non-Loop: only one crossing → finite candidates. In particular, the "cycle" of a non-looped Clip is the **end position of the original media content within the Clip** (the projection of s=D).

Both kinds of operation share the same set of candidates (offsets are all signed seconds relative to the Clip base start):

- edge (trim_left / trim_right edge drag): the moved edge falls exactly on a media boundary;
- slip (content shift): a media boundary aligns exactly with the Clip start (T=0) or end (T=len).
