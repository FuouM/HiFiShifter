# waveformPerf.bench.ts

Source: `frontend/src/waveform/waveformPerf.bench.ts`

Waveform rendering performance benchmark.

## Main contents

Times the three stages "scene build → geometry build → line-segment expansion" separately, and gives the total time of one complete frame draw.

## Purpose

Locates the real bottleneck of stutter at "10 tracks / 400 clips / small zoom". All three stages are pure functions (no dependency on DOM / React / WebGL), so they can be timed in Node outside the browser, both guiding optimization priorities and entering CI to guard against regressions.

## What this benchmark does **not** measure

The pan frame (`repaint()`) is not measured here — it is one uniform update plus one `drawArrays` and needs a real GL context to time, while the premise of its correctness ("geometry can be reused only when the viewport is still inside the build window and the rows are horizontally complete") is pure logic, pinned by unit tests in `geometryCache.test.ts`. This file is responsible for the cost "when a rebuild is mandatory", that is, the single-frame cost when scrolling crosses the margin window, zooming, switching the row window, or editing a clip.

## Relation to other modules

- Input: `runtime/timelinePerfScenario.ts` provides the clip distribution and coordinate projection, `perfFixtures.ts` provides synthetic peaks and `WaveformSceneRow[]`.
- Under test: `sceneBuilder.buildWaveformScene` / `geometry.buildWaveformGeometry` / `surfaceRenderer.expandLineSegmentsToQuads`.

## How to run

`npm run bench` (equivalent to `vitest bench`), or `npx vitest bench waveformPerf` to run only this file.

## Why several zoom tiers

The UI's zoom lower bound is decided by `resolveTimelineMinPxPerSec`: when content does not fit the viewport it is fixed at 4 px/s. So "zoom out until all 400 clips are visible" may not be reachable in the UI. Here both `"fitContent"` (theoretical worst) and `"zoomFloor"` (worst reachable in the UI) are measured, to avoid optimization decisions based on a wrong premise.
