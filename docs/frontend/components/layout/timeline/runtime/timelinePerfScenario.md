# timelinePerfScenario.ts

Source: `frontend/src/components/layout/timeline/runtime/timelinePerfScenario.ts`

The timeline performance scenario generator.

## Main content

Synthesizes "track + clip" test data at a given scale, and derives a coordinate projection (`TimelineAxis`) for direct consumption by the render chain.

## Purpose

Provides **reproducible, parameterizable** input for offline benchmarks and performance regression. Previously the clip duration and spacing were hard-coded (`lengthSec: 1.2`, `startSec = clipIndex * 1.5`), which cannot express real scales such as "10 tracks / 400 clips / 1 minute of audio", so here the duration, spacing, viewport width and zoom mode are all exposed as parameters.

## Why projection modes are needed

The UI's zoom lower bound is decided by `resolveTimelineMinPxPerSec`: when the content does not fit the viewport it takes `base` (4 px/s), and only when it fits does it drop to 0.5 px/s. This means "zoom a long timeline until you can see all of it" is often **unreachable** in the UI. To cover both "the worst case reachable in the UI" and "the theoretical worst case", this file provides three modes:

- `"fitContent"`: squeeze all content into the viewport (may be below the UI lower bound, used for probing the floor);
- `"zoomFloor"`: the minimum the UI can really zoom to (through `resolveTimelineMinPxPerSec`);
- a number: specify pxPerSec directly.

## Relation to other modules

- The output is consumed by `frontend/src/waveform/waveformPerf.bench.ts`, which converts it into `WaveformSceneRow[]` there (a reverse dependency on `waveform/` would form a cycle, so only pure-data tracks / clips are produced here).
- Coordinate projection is always built by `timelineAxis.ts`; this file does no multiplication conversions.
