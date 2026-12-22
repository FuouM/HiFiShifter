# selectionBandInstances.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/scene/selectionBandInstances.ts`

Parameter editor kernel · selection block instance building (pure functions)

## Contents

Projects the selection's time ranges (seconds) into rect instances in **viewport coordinates**: each time range produces one full-height translucent fill rect + four 1 CSS px borders.

## Why the selection block must be drawn in this (GL scene) layer

The layer-order contract is "selection **below** the curves" — the comment in `render.ts` states this clearly. But curves have long since moved to GL while the selection block stayed on the Canvas2D main canvas; the main canvas comes **after** the GL scene canvas in DOM order, and the browser composites "later on top", so the layer order was **reversed**: the 8% blue fill landed on top of the curves, and unselected parameter lines inside the selection also turned blue (user report: "the lower half of unselected parameter lines is tinted the same blue as the selected parameter line"). Moving the selection block into the GL scene layer and emitting it **before** `drawGlCurves` restores the pre-migration layer order.

## Why it shares the GL context with the grid but uses an independent program

Grid geometry is cached by content signature (scrolling causes zero rebuilds), whereas the selection block **changes every frame** (the selection is dragged, scrolling changes its viewport x). If it were put in the grid's instance buffer, the "repaint when geometry unchanged" optimization would freeze it; sharing the context but using an independent buffer gives each its own duty, and avoids requesting another WebGL context (the number of contexts is limited).

## Equivalence with the old Canvas2D implementation's geometry

The old code (`render.ts`, deleted with this migration) read:

```
ctx.fillRect(x0, 0, x1 - x0, h);
ctx.strokeRect(x0 + 0.5, 0.5, max(0, x1 - x0 - 1), h - 1);
```

After `strokeRect`'s path is expanded with the 0.5 offset + 1px line width, the four edges cover exactly `[x0, x0+1]`, `[x1-1, x1]` (horizontal) and `[0, 1]`, `[h-1, h]` (vertical). So four solid 1 CSS px rects reproduce them one by one here, visually identical pixel for pixel.

## Relationship to other modules

- Upstream: called by `pianoRollKernelHost` each frame after reading the selection block fields of the data mirror.
- Dependencies: `renderKernel/timelineAxis` (the only horizontal projection source), the `GridInstance` shape of `scene/gridInstances` (reuses the flat rect instance, avoiding a second equivalent type).
- Downstream: `writeFlatInstance` → WebGL2.
- Independence: pure functions, no dependency on DOM / WebGL / React; unit-testable in a node environment.
