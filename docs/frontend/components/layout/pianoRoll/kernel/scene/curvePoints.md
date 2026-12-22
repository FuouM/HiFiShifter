# curvePoints.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/scene/curvePoints.ts`

Parameter editor kernel · curve sample point projection (pure functions)

## Contents

Projects a parameter curve's **sample value sequence** into a sequence of viewport-coordinate points, reproducing the loop semantics of `drawCurveTimed` in `render.ts`: frame → seconds → viewport x, and value → viewport y (pitch curves carry a `+0.5` semitone offset).

## Purpose

After phase 3 moves curves to GL, geometry building needs the step "first obtain the point sequence". Extracting it as a pure function has two benefits: it is fully unit-testable in a node environment (GL and Canvas2D paths share the same projection, preventing divergence); and it makes the contract "return only visible points" explicit — which directly decides whether the dash phase is correct (see below).

## Why only **visible** points must be returned (rather than the whole curve)

The sample count can reach tens of thousands (measured: at minimum zoom the viewport covers 466 seconds); projecting the whole curve to vertices every frame is pure waste. Projecting only the visible segment is a performance contract, unrelated to dash phase.

## The dash phase is anchored on the **data**, not on the viewport

The return value additionally carries `dashPhasePx`: the **real arc length** from the curve start to the first visible point (the sum of Euclidean distances between adjacent sample points, including vertical movement). The caller uses it as the initial value of the arc-length accumulation, so the zero point of `mod(along + phase, period)` always lies on the curve's own start. When scrolling horizontally, phase and `along` change in sync with their sum unchanged, so the dashes "move with the content" on screen rather than re-laying out in place.

The historical contract was exactly the opposite: early on it required "accumulate arc length starting from index 0 (the first visible point)", on the grounds of aligning with Canvas2D's `lineDashOffset = 0`. That actually took a Canvas2D defect as the goal — the phase restarts from the viewport's left edge, so dashes "crawl" while scrolling. Now the GL path anchors on data, and the Canvas2D path compensates in the same way via `lineDashOffset`; both paths look the same.

## Relationship to other modules

- Upstream: curve sample values provided by the panel + `TimelineAxis` + `valueToY`.
- Downstream: `renderKernel/gl/polylineGeometry` (points → triangles).
- Independence: pure functions, no dependency on DOM / WebGL / React.
