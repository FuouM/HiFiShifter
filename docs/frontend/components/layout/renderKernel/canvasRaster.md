# canvasRaster.ts

Source: `frontend/src/components/layout/renderKernel/canvasRaster.ts`

Canvas DPR rasterisation contract.

## Main content

Provides one function, `rasterize()`: it converts CSS size + device pixel ratio into the canvas's physical size, and gives the `u_resolution` that WebGL shaders need.

## Purpose

Eliminate the **scale inconsistency** caused by each canvas handling DPR itself. Historical problems:

- The Clip body canvas used `Math.floor(w*dpr)` + `setTransform(dpr,…)`, with scale strictly = dpr;
- Waveform WebGL2 used `Math.round(w*dpr)` for `gl.viewport` but passed the CSS size into `u_resolution`, so NDC was stretched to `round(w*dpr)` physical pixels and the actual scale became `round(w*dpr)/w`, **not equal to dpr**; at dpr=1.25/1.5 or an odd width the edge deviation could reach half a pixel and jumped as the window width changed;
- The parameter editor's main canvas used a third rounding (`Math.floor`).

## Contract (the only one)

1. Drawing coordinates are always **CSS pixels**;
2. Physical size is always `Math.round(css * dpr)`;
3. WebGL's `u_resolution` must be passed `physical / dpr`, **not** the CSS size.
4. Clearing must cover the whole physical backing store (`clearCanvasPhysical`); `clearRect(0,0,cssW,cssH)` must not be reused: when `round(cssH*dpr)` rounds up, the bottom 0~0.5 physical rows are never cleared, and content drawn flush against the bottom permanently remains on the canvas's bottom edge.
5. **The CSS layout size must be recomputed as `physical / dpr`**, and the raw CSS size of the input must not be reused.

Derivation: vertices are in CSS space → NDC = `pos / (physical/dpr) * 2 - 1` → physical pixels = `pos * dpr`, strictly equivalent to Canvas2D's `setTransform(dpr,…)`.

## Why rule 5 is a hard requirement (root cause of a historical bug)

If, after rounding the physical size, the **unrounded** CSS size is still written back to `style.width`, the browser lays a backing store of `physical` physical pixels onto a layout box of `css * dpr` physical pixels, and the compositor does a **non-integer resampling** accordingly:

```
actual scale = (css * dpr) / round(css * dpr)  ≠  1
```

The error is at most 0.5 physical pixel and varies with `frac(css * dpr)` — showing up as "at some window widths the waveform is blurry and at others sharp", alternating with width parity at dpr=1.25/1.5 and vanishing exactly at dpr=2 (a phenomenon users reported). After writing back `physical / dpr`, `style × dpr` strictly equals `physical`, the scale is always 1, and the resampling and blur disappear together.

The cost is that the CSS layout size differs from the input by at most `0.5 / dpr` CSS px; the callers' canvases are all absolutely positioned and their parent containers are `overflow: hidden`, so this sub-pixel difference is clipped off, produces no scrollbars and does not squeeze sibling elements.

## Relationship with other modules

Used jointly by the timeline Clip body canvas, waveform WebGL2 and its Canvas2D fallback, and the parameter editor's main canvas and axis canvases; it depends on no business logic and can be tested independently.
