# edgeScrollAxis.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/edgeScrollAxis.ts`

Parameter editor kernel · axis abstraction for edge auto-scroll.

## Contents

1. `EdgeScrollAxis`: an axis only has to answer "in-band ratio + this frame's duration → this frame's displacement";
2. `EdgeScrollAxisPolicy`: band width / ratio cap / soft-start exponent;
3. `resolveEdgeScrollRatio`: the **only** geometry from pointer position to in-band ratio (forwards the implementation of `shared/edgeAutoScroll`; the geometry exists in one copy only);
4. `createHorizontalEdgeScrollAxis`: the standard implementation of the horizontal axis (pixel domain).

## Why the unit is handed to the axis

The horizontal axis unit is CSS px (`scrollLeft`); the vertical axis unit is the **parameter value** (center of the value range). The old implementation required both axes to be converted to px first, so the value axis was forced to detour through a 1600px `scrollTop` proxy domain, and the per-frame step had no upper bound in the unit of "value" — one stutter frame could cross the parameter values of several pixels, and when zoomed in could even cross 0.4 semitone. Once the axis owns its unit, the driver need not know any conversion, and the value axis can directly express "at most 0.0015 viewport per frame".

## What it does not do

- It does not schedule frames or read the clock (that is `edgeScrollDriver`'s job);
- It does not touch React state, and knows nothing of tools or parameter blocks;
- It does not decide "what to recompute after scrolling" (the caller decides via `onScrolled`).

## Symptoms of violating the boundary

If an axis starts returning "pixels" again instead of its own unit, the symptoms are: scroll feel changes with zoom (the narrower the value range, the faster it scrolls), or "the pointer rests at the edge but the view suddenly jumps a distance after a few frames".
