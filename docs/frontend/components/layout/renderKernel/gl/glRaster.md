# glRaster.ts

Source: `frontend/src/components/layout/renderKernel/gl/glRaster.ts`

Timeline render kernel · GL rasterisation parameters

## Main content

From "CSS size + devicePixelRatio", computes the canvas's physical size and the drawing coordinate system size: physical size = `round(css × dpr)` (the canvas's real pixels), drawing coordinate size = `physical / dpr`.

## Purpose

It keeps the same contract as the existing `runtime/canvasRaster.rasterize` (physical size rounded to an integer), but explicitly recomputes the "drawing coordinate size" as `physical / dpr`: WebGL's `u_resolution` must use this value to guarantee that vertex coordinates (CSS px) correspond 1:1 to physical pixels. If the passed-in CSS size were used directly, a half-physical-pixel cumulative offset (grid-line phase drift) would appear at fractional DPR.

The same recomputed value is also used to write back `canvas.style.width` (see the description of `cssWidthPx`): the layout box must be strictly `dpr` times the backing store, otherwise compositor resampling blurs the whole picture.

## Relationship with other modules

- Upstream: the host view calls it in the `ResizeObserver` callback;
- Downstream: `glContext` uses it to set `canvas.width/height` and `gl.viewport`, and programs use it to set `u_resolution`.
- Independence: pure function, depends on neither DOM nor WebGL, and can be unit-tested directly.
