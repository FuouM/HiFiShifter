# polylineDecimation.ts

Source: `frontend/src/components/layout/renderKernel/gl/polylineDecimation.ts`

Polyline decimation (pure function)

## Main content

Decimates a time-monotonic curve point sequence, **per device-pixel column**, to a density the eye can distinguish: each physical pixel column keeps at most 2 points (the column's y minimum and maximum), and each point carries its accumulated arc length in the **original sequence**.

## Purpose (what problem it solves)

At minimum zoom the parameter editor viewport of 1864 CSS px covers 466 seconds, and the curve is sampled at 200 points/second (`stride = 1` in `usePianoRollData.ts`):

| Quantity                       | Value   |
| ------------------------------ | ------- |
| Visible sample points          | ~93,200 |
| Physical pixel columns (dpr 2) | 3,728   |
| **Points per column**          | **25**  |

Points in the same column render on **the same pixel** and are visually completely redundant, but downstream pays for every point: Canvas2D does a `lineTo` per point (measured net 30.3 ms/frame), and GL expands 9 vertices per point (measured 213,595 points → 1,922,315 vertices → 32 ms/frame). Decimating per column turns the cost from **scaling with point count** into **scaling with pixel columns**, and both paths benefit.

## Why not change it into backend down-sampling (stride > 1)

The zero-IPC fast path of `selectionEditData.ts` requires `stride === 1` — **editing** depends on full-resolution data. Decimation can only happen in the rendering layer, and fetching must stay full-resolution.

## Precision contract (the verifiable form of "keep a certain precision")

1. **Envelope**: each column's y extremes are kept. When the curve turns back within one column, keeping only the first and last points would flatten the extremes, showing up as the octave jumps of the pitch curve being rounded off. This is the only place decimation truly loses information, so it must be preserved.
2. **Arc length**: `along` is taken from the **original** sequence. The dash phase advances by arc length (see the file header of `polylineGeometry`); if it were re-accumulated along the decimated polyline, the shortened arc length would make the dash pattern drift with zoom.
3. **End points**: the first and last points of the whole curve are always kept, otherwise both ends of the curve are cut short.
4. **Order**: the result x is monotonically non-decreasing, so the polyline neither self-intersects nor goes backwards.

## Relationship with other modules

- Upstream: the projection result of `pianoRoll/kernel/scene/curvePoints` (viewport coordinates, x monotonically non-decreasing).
- Downstream: `polylineGeometry.buildPolylineVertices` (points → triangles).
- Independence: pure function, depends on neither DOM, WebGL nor React.
