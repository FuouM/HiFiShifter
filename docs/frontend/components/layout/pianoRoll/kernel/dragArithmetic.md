# dragArithmetic.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/dragArithmetic.ts`

Parameter editor kernel · drag arithmetic (pure functions)

## Contents

Two coordinate conversions that recur in the parameter editor:

1. Selection frame range → sample indices (`selectionIndexRange`, with clamp);
2. Frame number → sample index (`frameToIndex`).

(The edge auto-scroll geometry used to live here; it is now shared with the timeline kernel in `components/layout/shared/edgeAutoScroll.ts`, see the note at the end of the file.)

## Units

The selection is already in **frames** (see `paramSelection.ts`), so there is no beat → frame conversion here any more: that layer (`selectionFrameRange` / `beatToFrameDelta` / `frameDeltaToBeat`) was deleted along with the unit rework. A side benefit is that the half-cell misalignment risk of "asymmetric rounding at both ends of beat → frame" disappears entirely: the selection hands over integer frames, and this module only projects frame → index.

## Purpose

This arithmetic was previously **copied 3 times** in `usePianoRollInteractions`: the selection stretch `buildDense`, the stretch start snapshot, and the morph overlay construction. All three must give **exactly the same** answer to "which sample points does the selection cover"; otherwise the stretch preview and the final commit are misaligned, by only half a cell, hard to see by eye and the hardest class of defect to track down. With a single implementation, the semantics are pinned by unit tests.

## Relationship to other modules

- Upstream: the gesture paths of `usePianoRollInteractions` (selection stretch / morph / copy-cut).
- Downstream: `selectionEditData` (fetch full-resolution data by slice), `polylineGeometry` (not consumed directly, but the frame↔index conversion of the drawing path must follow the same rule as here).
- Independence: pure functions, no dependency on DOM / WebGL / React.

## Design constraints (each has a unit test)

1. **The last frame is `frameCount - 1`.** The selection is a half-open interval `[startFrame, start+count)` while sample indices are a closed interval, so the right end must step back one frame. Without that, one frame outside the selection is pulled into the window — exactly the source of the half-cell misalignment in the old implementation (beat endpoint `ceil` then projection).
2. **Indices must be clamped to `[0, len-1]` and guarantee `startIdx <= endIdx`.** The coverage window of the curve data is given by the backend per request, and the selection may exceed it; without clamping, slicing yields an empty array and the whole feature **silently fails** (no error, it just does nothing).
3. **`stride` is normalized to ≥1.** Consistent with the existing `Math.max(1, stride)`: `stride = 0` would make the index division yield Infinity, which clamps to the last position — seemingly "harmless" but semantically completely wrong.
4. **Invalid input returns `null`**, not an empty range. Callers exit early on it; returning an empty range would conflate "no data" with "empty selection".
