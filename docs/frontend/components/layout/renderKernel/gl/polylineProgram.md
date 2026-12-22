# polylineProgram.ts

Source: `frontend/src/components/layout/renderKernel/gl/polylineProgram.ts`

Render kernel · polyline program (polyline stroking)

## Main content

Encapsulates a WebGL2 program of "vertex buffer + distance field": the vertex shader projects by the viewport origin, and the fragment shader uses the **distance to the centre line** carried by the vertices for sub-pixel anti-aliasing and the **accumulated arc length** for the dash phase; it also supports rectangle clipping (`gl.scissor`) and premultiplied-alpha blending.

## Purpose

The parameter editor's curve layers (detected curve, original / edited envelope, secondary parameters, reference lines, selection highlight, clipboard preview) used to call `lineTo` once per sample point per frame — measured 1648 JS→native calls per frame for a single curve. This program turns them into "one vertex upload + one draw call".

## Relationship with other modules

- Upstream: `gl/polylineGeometry` produces the vertex buffer (`[x, y, along, across]` per vertex).
- Dependency: `glContext` provides gl and the rasterisation target; `instanceBuffer` provides the capacity policy.

## Design constraints

1. **`u_halfWidth` must be passed explicitly by the caller**: the range of `across` in the vertices is `±(lineWidth/2 + AA margin)`, wider than the geometric edge, so the coverage threshold **cannot** be derived back from `max|across|` (see the file header of `polylineGeometry`).
2. **The anti-aliasing width is 1 device pixel** (`1/dpr` CSS px), matching the edge transition scale of Canvas2D; this is the precondition for "non-integer line widths (1.8 / 2.6 / 3.2 / 3.6) must also look equally thick".
3. **The dash phase advances by arc length**, with the zero point given by the caller via `u_dashPhase` and anchored on the **data** (the content-coordinate distance of the curve start): when scrolling horizontally the phase does not change with the viewport, and the dashes follow the content. The projection layer (`projectCurvePoints`) computes this offset.
4. Premultiplied alpha output + `blendFunc(ONE, ONE_MINUS_SRC_ALPHA)`, like the other programs; the blend state is set before every draw (each program is responsible for its own, avoiding cross-program state leakage).
5. Clipping uses `gl.scissor`: the clip areas of the two curve layers that need clipping (selection highlight, clipboard preview) are both **axis-aligned rectangles**, which falls exactly within scissor's abilities, so no stencil buffer is needed.
6. **The coverage formula and `gl/polylineCoverage.ts` are two equivalent implementations**: GLSL cannot import TS, and shader math cannot be unit-tested in the node environment (no WebGL). So the formula is extracted as a testable TS reference implementation, and the `FRAGMENT_SHADER` of this file keeps a line-by-line equivalent copy. **Changing one means changing the other.**
