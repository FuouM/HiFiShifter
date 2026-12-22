# frameProfiler.ts

Source: `frontend/src/dev/frameProfiler.ts`

dev-only: frame-rate and per-layer timing probe.

## Why it is needed

The user's environment has no Chrome DevTools Performance panel, and the **big remaining parts of the render path (React commit, browser layout/paint) have no offline benchmark** — two earlier inference-based optimizations bet wrong once (waveform per-clip overhead) and once directly caused zoom jitter (flushSync). Continuing to act without data is continuing to shoot blind.

## Main contents

- an rAF loop measuring frame intervals (FPS / p50 / p95);
- `recordLayer(name, ms)`: the frame committer reports draw time per layer;
- `recordReact(ms)`: React `<Profiler>` reports commit time;
- renders a small overlay itself (top right), refreshing the aggregated snapshot every 500 ms.

## Overhead

Per layer per frame 2 calls of `performance.now()` + one aggregation at the end, on the order of microseconds, negligible relative to the measured object. Still dev-only: started by `main.tsx` under `import.meta.env.DEV`, not bundled in production builds.

## Relation to other modules

- Data producers: `timelineFrameCommitter.commit()` (layer timing), the `<Profiler>` in `TimelinePanel` (React commit time).
- Hooked through `globalThis.__hfsFrameProfiler`, **with no static import dependency on production modules** — production modules only do one property lookup, which costs nothing when not enabled.
- Switch: localStorage "hifishifter.frameProfiler" === "1"; the PERF panel has a button.
