# perfFixtures.ts

Source: `frontend/src/waveform/perfFixtures.ts`

Synthetic data source and scene-row builder for waveform performance benchmarks.

## Main contents

- `createSyntheticPeakSource()`: generates deterministic min/max peak data and implements the `WaveformPeakResolver` interface, directly consumable by `buildWaveformGeometry`;
- `buildSceneRows()`: converts the pure-data clips produced by `buildTimelinePerfScenario` into `WaveformSceneRow[]`.

## Purpose

Lets the waveform render chain (scene → geometry → quads) be timed in Node **detached from React / DOM / WebGL**. The three core functions are all pure; they only need correctly shaped data, with no real audio and no mipmap cache.

## Relation to other modules

- Input: tracks / clips (pure data) from `runtime/timelinePerfScenario.ts`.
- Output: `WaveformSceneRow[]` of `waveform/sceneBuilder.ts` and `WaveformPeakResolver` of `waveform/geometry.ts`.
- For benchmarks and tests only, **must never** be referenced by production code.

## Data realism convention

Peak density and level selection must replicate production behavior: generation is by L2 (divisionFactor = 4096) by default, about 10.8 peaks/s at 44.1 kHz — exactly the level `selectLevel()` picks for the "overview / small zoom" tier. The slice indices and the computation of `dataStartSec` / `dataDurationSec` are word-for-word identical to `waveformMipmapStore.getBestSliceView()`, otherwise the scan volume measured by the benchmark would be distorted.
