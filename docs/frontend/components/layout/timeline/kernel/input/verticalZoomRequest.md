# verticalZoomRequest.ts

Source: `frontend/src/components/layout/timeline/kernel/input/verticalZoomRequest.ts`

Timeline kernel · resolving the vertical zoom "request".

## Main content

- `resolveVerticalZoomStep()`: resolves one vertical zoom gesture into a **request** (target row height + anchor invariant), or `null` (this step produces no zoom);
- `resolveVerticalZoomScrollTop()`: when the request lands, recomputes the vertical position from the committed row height.

## Purpose: why vertical zoom becomes a "request" rather than "the kernel takes effect immediately"

The ground truth of row height is in React (the left track headers and the kernel must share the same source). If the kernel changes the row height **first**, the mirror only lands at the next commit, so there is necessarily a one-frame window where "the kernel already has the new row height while the React side (waveform row geometry, ruler derived values, scrollbar scale) still has the old one". What the user sees is "a vertical twitch after vertical zoom". Horizontal zoom was already changed to request style for the same reason (see the explanation of the host's `applyHorizontalWheelZoom`: the ruler is DOM and is laid out with React's `pxPerSec`, so switching zoom in different frames would twitch), and the track header path likewise (`TrackList`'s `pendingVerticalZoomRef` + the layout effect after the row height lands). This module computes "how much to zoom and where to anchor" as a transferable request that can land later, so the canvas path is also brought under the same contract.

## Why the anchor records "row number" instead of "pixels"

When the request is made it is not yet known which row height React will finally commit (consecutive wheel events get coalesced into the last commit), so scrollTop cannot be fixed beforehand. Record "the row position at the pointer (in row units)", this **zoom invariant**, and when landing, multiply by the row height that actually took effect. Continuous gestures and coalesced commits are then naturally correct.

## Relation to other modules

- Upstream: the vertical-zoom branch of the host's `onWheel` (gesture parsing and direction decision are in `wheelZoomIntent`).
- Downstream: the host hands the request to React (`onRowHeightChange`); after the row height lands, `applyPendingVerticalZoom` calls `resolveVerticalZoomScrollTop` to recompute the position and commits atomically.
- Independence: pure function, no DOM / React / GL dependency, directly unit-testable in a node environment.
