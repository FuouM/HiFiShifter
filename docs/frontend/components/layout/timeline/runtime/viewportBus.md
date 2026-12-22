# viewportBus.ts

Source: `frontend/src/components/layout/timeline/runtime/viewportBus.ts`

The viewport bus factory.

## Main content

Packages a "projection + frame committer" into a bus: the outside only commits projection changes, and the bus broadcasts them to all registered layers.

## Purpose

The timeline and the parameter editor each used to keep a copy of the bus implementation, and the snapshot fields were inconsistent (the timeline had scrollTopPx / revision, the parameter editor did not, so a newly mounted waveform surface would read a snapshot left over by the previous panel instance). Now both sides share the same implementation and the same contract.

## Contract

- Commits are **synchronous**: scroll events fire before the browser paints, and only synchronous dispatch guarantees that the sticky layer and the native-scrolling DOM content layer land in the same frame. Any rAF / microtask delay causes a visible misalignment of one frame or more.
- If the projection is identical, the whole redraw round is skipped (deduplicated by the frame committer).

## Relation to other modules

- Facades: `utils/timelineViewportBus.ts` and `pianoRoll/pianoRollViewportBus.ts` each hold an instance and keep this panel's compatible API.
- Dependencies: `timelineAxis.ts` (projection) and `timelineFrameCommitter.ts` (dispatch).
