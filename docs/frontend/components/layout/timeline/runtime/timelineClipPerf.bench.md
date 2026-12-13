# timelineClipPerf.bench.ts

Source: `frontend/src/components/layout/timeline/runtime/timelineClipPerf.bench.ts`

The offline performance benchmark of the clip body render chain.

## Main content

Times the three stages "visible-set grouping → sparse render model → per-clip visual style" separately, and gives the full total for one frame.

## Purpose

The waveform-side chain is already covered by `waveform/waveformPerf.bench.ts`, but **the clip body canvas never had a reproducible quantitative means**, even though every frame it runs, for every visible clip, roundRect + clip + multiple fillRect/stroke + text measurement. This benchmark measures the **pure-compute part** that can run under Node, to judge where optimization effort should go.

## Coverage and limitations

- Covered: `buildTimelineRenderModel` (all-clip grouping + window clipping), `buildSparseClipRenderModel` (geometry projection + overlap detection), `buildTimelineClipVisualStyle` (style objects and label strings).
- **Not covered**: the real Canvas2D drawing calls inside `drawTimelineCanvas` (they need a DOM). This benchmark is therefore a lower bound: the real frame time can only be higher.
- Under Node `measureText` degrades to a fixed-character-width estimate (see `getMeasureCtx` in timelineCanvasStyle), so the real cost of text measurement is also not counted, again a lower bound.

## Relation to other modules

- Under test: `timelineRenderModel.ts` / `timelineCanvasModel.ts` / `timelineCanvasStyle.ts`.
- Reference: `waveform/waveformPerf.bench.ts` (same scenarios and style).

## Running

`npm run bench`, or `npx vitest bench timelineClipPerf`.
