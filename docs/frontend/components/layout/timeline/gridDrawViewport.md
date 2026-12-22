# gridDrawViewport.ts

Source: `frontend/src/components/layout/timeline/gridDrawViewport.ts`

The viewport-source decision for BackgroundGrid imperative redraws.

## Why this decision is needed

The grid (sticky layer) has two redraw paths:

- Viewport bus paint: `paint: (axis) => draw(axis.scrollLeftPx, axis.scrollTopPx)`. The bus snapshot is committed synchronously inside the scroll event and equals the actual offset of the native scroller (DOM ground truth).
- React redraw effect: triggered when data dependencies (ticks / contentWidth / size ...) change.

The `scrollLeft` state committed by React is a **quantized value**: `useTimelineState` commits through rAF with a dead zone of `REACT_SCROLL_STEP_PX` (256px), designed for windowing/clipping (downstream windows always carry a 256px buffer). It can **lag the native scroll permanently** by 0–255px: after a small scroll the dead zone no longer lets a commit through, and the per-frame reconciliation only reconciles "bus ↔ native scroller" (it skips when the two agree), so it never commits the React state.

Therefore the React redraw effect **must never** use the quantized state as the draw offset. Dragging a clip changes data dependencies such as `contentWidth` every frame. Once that path redraws with the lagging offset, the frame committer deduplicates and skips the correction via `axisEquals` because the bus projection did not change, and the reconciliation loop cannot detect it either. The grid then stays at the wrong offset until the next scroll/zoom. The symptom is "the grid is offset after dragging a clip".

## Contract

When a viewport bus is provided, the draw offset **always** comes from the bus snapshot (both horizontal and vertical; the vertical clip `contentBottomPx` is also derived from the same snapshot, so the React redraw and the bus paint output are **pixel-identical**). Only when there is no bus (the parameter editor transitional path) or the snapshot is invalid does it fall back to props.
