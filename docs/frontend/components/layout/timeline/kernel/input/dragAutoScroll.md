# dragAutoScroll.ts

Source: `frontend/src/components/layout/timeline/kernel/input/dragAutoScroll.ts`

Timeline render kernel · edge auto-scroll while dragging.

## Main content

Resolves "the pointer is parked at the viewport edge during a drag" into a **per-frame horizontal scroll step** and drives `ScrollKernel` to scroll:

- `resolveDragEdgeScroll()`: pointer position + container bounds + milliseconds per frame → step (CSS px);
- the constants `DRAG_EDGE_SCROLL_BAND_PX` / `DRAG_EDGE_SCROLL_MAX_SPEED_PX_PER_SEC`;
- `shouldAutoScrollForGesture()`: which gestures need auto-scroll.

## Purpose: why it must exist

Kernel self-drawn scrolling has no native scroll container, so the browser does **not** auto-scroll when a drag nears the edge. Without this layer, once a clip is dragged to the viewport edge the pointer can reach, it can no longer move further right. That is the second cause of "dragging hard to the right gets stuck" (the first was the removed self-referential `projectSec` upper bound, see `interaction/dragGeometry`). The design document `docs/plans/2026-09-11-timeline-unified-render-kernel-design.md` already said "drive ScrollKernel auto-scroll when dragging to the edge", but it was never implemented.

## The geometry is now shared with the parameter editor

The step formula, edge band width and ratio cap were moved into `components/layout/shared/edgeAutoScroll.ts`. Previously the two kernels each had their own **implementation**, two copies of the same formula. After sharing, the formula has only one definition. The two sides keeping their own speed constants is **intentional**: timeline 720 px/s (clips are wider, and scrolling too fast makes precise landing hard), parameter editor 1080 px/s (curve editing needs to cross the project faster). The `DRAG_EDGE_SCROLL_*` names in this module are unchanged, so the timeline-side call sites and unit tests needed zero changes.

## Relation to other modules

- Upstream: the host `host/timelineKernelHost` calls it in the drag frames of gestures such as `clip-drag` / `clip-trim` / `clip-fade` (see the `applyDragPreview` call sites).
- Downstream: the host hands the step to `ScrollKernel.setScrollLeft` (clamping is done uniformly there).
- Independence: pure function, no DOM / React dependency, directly unit-testable (this module's test is the regression lock).
