# timelineFrameCommitter.ts

Source: `frontend/src/components/layout/timeline/runtime/timelineFrameCommitter.ts`

The timeline frame committer.

## Main content

Dispatches one viewport change (scroll / zoom) to all registered layers, in a fixed order, executed synchronously, and deduplicates completely identical projections.

## Purpose

Previously each layer had its own trigger: the clip body canvas and the waveform subscribed to the viewport bus, the background grid was called by `useTimelineState` through a hand-written imperative bridge, and the ruler and playhead changed the DOM directly. Whenever a new viewport-change path was added and one of them was missed, that layer would diverge from the others, and it could only be rescued on the next frame by the "per-frame reconciliation", showing up as a one-frame misalignment.

The committer consolidates the entry into one: any viewport change only calls `commit(axis)`, and all layers redraw in the same frame, in order.

## Relation to other modules

- Producers: `timelineViewportBus` / `pianoRollViewportBus` call it on emit.
- Consumers: the background grid, clip body canvas, waveform surface, grid overlay, etc. register as layers.
- Dependency: the projection and `axisEquals` dedup provided by `timelineAxis.ts`.
