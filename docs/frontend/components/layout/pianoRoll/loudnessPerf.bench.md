# loudnessPerf.bench.ts

Source: `frontend/src/components/layout/pianoRoll/loudnessPerf.bench.ts`

Regression benchmark for the parameter-editor waveform's **per-frame rebuild cost** (real call shape).

## Why a separate one

The geometry layer calls the amplitude mapping by **in-column gain slice** — one typical rebuild (1 row × 2624px window × L0 peak density) generates tens of thousands of queries. Any work in a query that "could have been cached" (string parsing, object allocation, repeated curve sampling) is amplified into tens of milliseconds of stutter per frame (the user-reported "stutter when editing volume/dynamics"). This benchmark pins three paths in the same scenario to compare them, preventing such a regression from being reintroduced.

## Two scenarios: fine zoom and coarse zoom

The zoom level changes more than peak density:

- **Fine zoom** (150 px/s, L0 density) has the most columns and the narrowest window per column; it is the "columns × slices"-dominated case (2112 columns × 16 slices);
- **Coarse zoom** (6 px/s) has fewer columns and a wider window per column, and the **upper-bound-clamped** per-frame enumeration window widens accordingly (`levelCeilingOverWindow` window = column width / 16), which is another cost curve — a lookup-table implementation that is only friendly to fine zoom is exposed here immediately.

## Rebuilds per frame are not pinned here

"Multiple requests within one frame rebuild only once" is guaranteed by the paint scheduler (`PianoRollPanel`'s `waveformRepaintLoop` → `renderKernel/renderLoop`); its invariants are covered by `renderKernel/renderLoop.test.ts` ("multiple invalidates within one frame schedule only once and draw only once") and `loudnessLutEquivalence.test.ts` (lookup does not grow with query count). This benchmark only covers the cost of a **single rebuild**.

## Running

`npx vitest bench src/components/layout/pianoRoll/loudnessPerf.bench.ts`
