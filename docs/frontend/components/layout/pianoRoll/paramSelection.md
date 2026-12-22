# paramSelection.ts

Source: `frontend/src/components/layout/pianoRoll/paramSelection.ts`

paramSelection.ts — the multi-selection model of the parameter editor (piano roll).

## The unit is frames, not beats

Selections are always expressed in the **project-level parameter frame grid**: `frame_period_ms` is a project-level constant (the backend `state.rs`'s `frame_period_ms()` always returns 5.0, ignoring per-track state), so the frame number is an absolute time coordinate **independent of bpm / Tempo Map**, with a unique conversion: `sec = frame × framePeriodMs / 1000`.

Previously the selection stored **beats** (`beat × secPerBeat`, `secPerBeat = 60 / bpm`). So "changing bpm" would reinterpret the same selection at another moment — the selection moved on screen with bpm, and the frame range it actually acted on changed too. That is not the intended interaction: a selection should be determined only by pointer pixels, zoom and scroll. Frame numbers have no such hidden dependency.

## The type is the backend's FrameRange

`{startFrame, frameCount}` (half-open interval `[startFrame, startFrame + frameCount)`) is exactly the type already used by `get/set_param_frames`, `mapClipboardToTargetRanges` and `applySelectionEditOverRanges`, so the selection can be **passed straight through** to these consumers without another layer of conversion.

## Pointer → boundary: two rules, landing "between two frames"

The pointer gives a **continuous frame coordinate**, and the selection stores integer frames. The sample point of frame k is drawn at `x = framesToTime(k)`, visually occupying half a frame on each side, so the two boundaries are drawn **between two frames** (`k ± 0.5`), and each is determined by one rule:

- **Left** boundary = the frame **nearest** the pointer (`frameBoundLeftFromPointer`): pointer in `[0, 0.5)` → frame 0 (left cut `-0.5`) → **frame 0 can be selected**; pointer in `[0.5, 1.5)` → frame 1 (left cut `0.5`).
- **Right** boundary = **after the frame the pointer is on** (`frameBoundRightFromPointer`): pointer in `[k, k+1)` → up to and including frame k (right cut `k + 0.5`).

The two rules are **deliberately asymmetric** (the start includes the frame where the hand pressed, the end stops where the hand stopped). {@link frameRangeFromPointers} is the only place that pairs them (and guarantees at least one frame is selected), and {@link resizeFrameRangeEdge} uses the corresponding one depending on which boundary was grabbed.

## Legal selection area = frame 0 and after

**There are no frames to select before the project start**, therefore:

- The left boundary is clamped down to 0: when the pointer lands in the extra space to the left of the start (the negative-time zone as wide as the track header when synced to the timeline), the selection stops at the project start and does not pull in negative frames;
- When both pointer positions land before the start, **no selection is produced** — dragging in that blank area neither creates a new selection nor moves the original one.

So that extra space can contribute at most the single position "project start", and **does not** inflate frame 0's hit range into the whole space (it is like any other frame: its own half frame + the front half of the next frame).

The cut points are the **rendering / hit-testing** convention: {@link frameRangeStartCut} / {@link frameRangeEndCut} are the only "frame boundary → cut point" recomputation places, and {@link rangeIndexAtFrame} also decides by the cut interval, so "the pointer is inside a segment" and "the drawn band" agree pixel for pixel.

## The data path does not go through pointer rules

Select-all, clipboard derivation and stretch windows are quantities that are integer frames to begin with, and are constructed directly via {@link frameRangeFromFrames} — they should not be shifted by half a frame again by "nearest frame / after the frame it is on".

## Invariants

The selection this module returns always satisfies:

1. Segments are in ascending `startFrame` order;
2. Any two segments are disjoint and also non-adjacent (adjacent ones merge) — this is the premise for the semantics "each segment computes its statistics independently": if two adjacent segments coexisted, one segment's edge fade would cross into another's start;
3. `frameCount >= 0`, non-finite values do not take part;
4. `frameCount === 0` = the **zero-length selection** left by a single click (the two cut points coincide): drawn with no width, and the edge hit band (`SELECTION_EDGE_MIN_WIDTH_PX`) likewise decides "there is no edge to grab" from it.

Normalization **does not clamp negative values**: when dragging to the left of 0 the selection goes out of bounds along with the data (rendering clips it naturally), same as before the rework — clamping to 0 here would permanently eat the selection width during the out-of-bounds period. Clamping happens only in {@link selectionToFrameRanges} (the frame ranges handed to the backend: start clamped to `>= 0`, with the out-of-bounds part cut off).

## Two interval conventions deliberately coexist

Each has a clear use, with comments at the boundary:

- `FrameRange` (half-open `[start, start + count)`) — the selection itself, and all frame ranges handed to the backend. `frameCount` is "how many frames to write", with no +1/-1 conversion.
- `FrameSpan` (closed interval `[start, end]`) — editing windows: {@link mergeFrameWindows} merges windows by "adjacent frames merge", reused by the multi-segment edit plan of `selectionEditData`.
