# useTimelineState.ts

Source: `frontend/src/components/layout/timeline/hooks/useTimelineState.ts`

All state / ref / viewport / scroll logic of the Timeline panel.

Split out of TimelinePanel.tsx. It centrally manages:

- `useState` / `useRef` declarations
- pxPerSec / rowHeight persistence & zoom
- viewport size monitoring (ResizeObserver)
- `syncScrollLeft` → direct DOM pass-through + `timelineViewportBus`
- coordinate conversions `secFromClientX` / `trackIdFromClientY` / `rowTopForTrackId`
- the utility functions `snapSec` / `isEditableTarget`
- `setPlayheadFromClientX`, the playhead drag drop point
- keyboard listening for `altPressed` (stretch modifier)
- derived computation of bars / contentWidth / contentHeight
- Mipmap preloading
