# sharedViewportNotify.ts

Source: `frontend/src/components/layout/timeline/runtime/sharedViewportNotify.ts`

Shared horizontal viewport · the decision "should this frame notify the panel".

## Main content

Each draw frame, the timeline kernel hands the horizontal viewport to the panel (`onScrollLeftFrame`), and this function decides whether this frame needs to notify. The dedup key is **the whole `{scrollLeft, pxPerSec}` pair**, not only the position.

## Why the whole pair must be looked at (the root cause of a real defect)

When synchronizing "the parameter editor's horizontal position and zoom to the timeline", the shared viewport is a pair of true values, and the parameter editor consumes the **whole pair**: the position decides which segment it draws, and the zoom decides its grid/ruler density. If the timeline kernel deduplicated only by `scrollLeft`, it would miss the step where **the zoom changes but the position does not**:

```
Cursor near the project start, wheel zoom out
  → the anchor position of resolveHorizontalWheelZoom is clamped back to 0 by the range (same as the current position)
  → scrollLeft unchanged → no notification → the shared viewport still holds the old zoom
  → the parameter editor stays at the old zoom: the grid/ruler of the two panels have different densities from now on
```

Measured (browser 1920×1200, mock project 120s, cursor x=800): three consecutive wheel zoom-outs took the timeline 150 → 135 → 121.5 → 109.35 px/s, while the parameter editor **stayed at 150 px/s** (`getViewport().pxPerSec` of `__hsPianoRollKernel`), and the ruler/grid density clearly differed on screen. Zooming in has no such problem: zooming in at the same anchor shifts the position right (0 → 55.6), `scrollLeft` changes, and the notification happens as usual.

## Contract

- Any component changes → notify (`scrollLeft` and `pxPerSec` must arrive together in the same frame, not split into two notifications);
- Neither component changed → do not notify (to avoid idle spinning: the draw frame is hot, and a notification would also trigger one `emit`);
- First notification (`last*` is `NaN`) → must notify: `NaN !== NaN` is always true, no special case needed.
