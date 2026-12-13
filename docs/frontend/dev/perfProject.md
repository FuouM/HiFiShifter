# perfProject.ts

Source: `frontend/src/dev/perfProject.ts`

dev-only: one-click generation of a large-scale "performance project" for profiling timeline zoom/pan on a real machine.

## Main contents

- `buildPerfTimeline()`: synthesizes a backend `TimelineState` snapshot of the given scale (several tracks × several clips per track, equal length, end to end);
- `installSyntheticPeakSource()`: short-circuits `waveformMipmapStore`'s data fetch for the `hs-perf://` prefix to synthetic peaks, cutting off IPC to the backend;
- `generatePerfProject()`: dispatches `applyTimelinePayload` to land it and returns a scale summary.

## Purpose

A real-machine Performance recording needs a scale like "10 tracks / 400 clips / overview zoom", and importing 400 audio files by hand is unrealistic; moreover, without real audio files the mipmap store treats fake paths as "not ready yet" and retries IPC repeatedly on a 3-second cooldown. This module uses synthetic peaks so that the **waveform overhead matches real data** (peak density and the slicing formula are word-for-word identical to `waveformMipmapStore.getBestSliceView()`), which makes the profile results trustworthy.

## Relation to other modules

- Upstream: `main.tsx` dynamically imports it under `import.meta.env.DEV`; not bundled in production builds.
- Lateral: `features/session/sessionSlice.applyTimelinePayload` (the only write entry), `utils/waveformMipmapStore` (runtime monkey patch short-circuit), `waveform/perfFixtures.createSyntheticPeakSource` (synthetic data source).
- Consumers: no production consumers. Triggered only via `window.__hsPerf` or `?perf=N`.

## Important constraint

The generated project is a **read-only observation state**: the backend does not know these clips / tracks, and any operation that triggers a remote thunk (click-select, drag, Ctrl+Z, playback, recording, fetchTimeline…) overwrites `state.clips` wholesale with the backend snapshot and wipes the perf project. **During measurement only scroll and zoom; do not edit.**
