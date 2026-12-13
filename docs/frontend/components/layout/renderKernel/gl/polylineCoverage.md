# polylineCoverage.ts

Source: `frontend/src/components/layout/renderKernel/gl/polylineCoverage.ts`

Polyline coverage computation (pure functions, a reference implementation of the shader math)

## Main content

Extracts the two coverage computations in the `polylineProgram` fragment shader into pure TypeScript functions:

1. **Cross-line coverage**: sub-pixel anti-aliasing from the "signed distance to the centre line";
2. **Dash coverage**: the dash pattern (including end-point anti-aliasing) from the "accumulated arc length along the line".

## Purpose

The math inside a shader cannot be unit-tested in the node environment (no WebGL), yet it is exactly the core of "whether the curve looks right": the anti-aliasing transition width, dash density, half-coverage values at boundaries. Once the same math is written as a TS reference implementation it can be fully unit-tested, and the GLSL keeps a line-by-line equivalent copy noted here — this is the project's existing way of handling "shader math that cannot be tested directly" (compare the comment convention of `sdfBoxProgram`).

## Why not "shader reads TS"

GLSL cannot import TS; generating the formulas into strings and concatenating them would make the shader lose readability and compile-time checking. So the choice is "two equivalent implementations + a tested reference implementation + a sync obligation noted at the top".

## Sync obligation

When changing the formulas of this file, you **must** change the corresponding section of `FRAGMENT_SHADER` in `polylineProgram.ts` too, otherwise the two silently diverge.

## Relationship with other modules

- Upstream: none (pure math).
- Downstream: `polylineProgram` (the GLSL copy); unit tests cover this file directly.
- Independence: pure function, depends on neither DOM, WebGL nor React.
