# dragGeometry.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/dragGeometry.ts`

Timeline render kernel · drag geometry conversion.

## Main content

Converts "the horizontal displacement of the pointer in content coordinates" into the clip's new start time, clamped to the project range; converts the vertical position into the target track index and decides "whether it falls below all tracks" (the new-track sentinel).

## Purpose

Kernel gestures are only responsible for **geometry**: hit, displacement conversion, target track decision. Edit semantics (snapping, transactions, optimistic updates, backend commit) all stay on the React side, reusing the existing implementation. If both sides snapped, the rules would diverge (the old implementation's snap point is `snapTimelineDetailed`, which carries context such as inter-track avoidance and grid step).

## Relation to other modules

- Upstream: the `clip-drag` gesture of `host/timelineKernelHost` calls it every frame.
- Downstream: the callback hands the result to the React side (the drag commit chain of `TimelinePanel`).
- Independence: pure function, no DOM / React dependency, directly unit-testable.

## Design constraints

1. Clamping is **computed once, at write time** (the same convention as `ScrollKernel`): the `startSec` the caller gets is always a legal value, and there is no intermediate state of "write an out-of-range value first, read back the corrected one".
2. Move (`resolveDragDelta`) is **bounded only below by 0 and has no upper bound**: moving right should be able to go past the current project end, with the automatic extension of `moveClipStart` and the backend `ensure_project_end_sec` growing the project duration. The old "project length − clip length" upper bound was a self-referential boundary (the dragged clip itself defines the upper bound), which prevented the automatic extension from ever triggering, manifesting as "there is an invisible boundary when dragging right" (see that function's comment).

    Trim / stretch (`resolveTrimEdge`) likewise are **not clamped by the project end**: they change the **length**, which has no "automatically extend the project" semantics to carry it. So, consistent with the old implementation, only the `TRIM_MAX_LENGTH_SEC` guard value is kept as the upper bound (the same source as `clamp(…, minLen, 10_000)` in the old implementation's `useEditDrag`). The part beyond the project end is handled by the render pipeline as tail silence, and the project duration grows naturally according to `resolveScrollableProjectSec` (the larger of the backend duration and the end of the rightmost clip). Clamping here to `projectSec` would disable "trim/stretch a clip beyond the project" altogether, with no hint to the user (the same kind of problem as "an invisible boundary when dragging right").

3. When `pxPerSec` is invalid (0 / NaN / negative) it degrades to "produce no displacement" instead of producing `NaN`: once `NaN` appears in the drag hot path, geometry and hit testing both fail and are hard to locate.
