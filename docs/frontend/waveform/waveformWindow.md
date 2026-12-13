# waveformWindow.ts

Source: `frontend/src/waveform/waveformWindow.ts`

Computation of the waveform geometry window and the render origin (pure functions).

## Main contents

From "scroll position + canvas size + dpr + row-data coverage", computes:

- the content-coordinate window the geometry is built in, `[windowStart, windowEnd] × [windowTop, windowBottom]`;
- the render origin `(originXPx, originYPx)` = the position of the viewport's top-left corner in that window's local coordinates.

## Core invariant: the origin must land on the device-pixel grid

Vertices are in **window-local coordinates**, and the shader / `setTransform` computes the screen position as `screen = local − snap(origin, dpr)` (the renderer snaps the origin uniformly, see `surfaceRenderer.snappedOriginPx`). The ideal screen position is `contentX − scrollLeft`. Substituting `local = contentX − windowStart`:

```
screen = contentX − scrollLeft + [origin − snap(origin, dpr)]
                           ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ residual
```

The residual depends only on the fractional phase of `origin`. **It must be constantly 0**, otherwise the whole waveform shifts relative to the grid / Clips / parameter curves by up to half a physical pixel.

Historical defect (user-reported "the waveform shakes horizontally when dragging the window width"):

- Horizontally, `origin = scrollLeft − windowStart = marginPx` (the margin), and the margin is `round(width × 0.25)` — an **integer number of CSS pixels**. With fractional dpr such as 1.25 / 1.5, `margin × dpr` is not an integer, and the snap residual cycles between ±0.5 physical pixels; the margin changes with viewport width, so dragging the width makes the waveform jump back and forth (measured 200 jumps within an 800px width sweep).
- Vertically, `origin = scrollTop − windowTop`, and `windowTop` is the first row's top (an integer content coordinate), which likewise produces a residual under fractional dpr (appearing as a constant sub-pixel misalignment, shaking when the row height changes).

So this module constructs the origins in **both directions to be device-pixel aligned**: horizontally an integer number of physical pixels of margin; vertically it first snaps `scrollTop − firstRowTop` and then derives the window start back from it (the start may therefore deviate from the first row's top by up to half a physical pixel — it is only the coordinate base of the geometry, and this offset cancels exactly with the origin, leaving the screen position unchanged value by value).

## Relation to other modules

- Upstream: `WaveformSurface.draw()`;
- Downstream: `sceneBuilder` (consumes the window), `surfaceRenderer` (consumes the origin), `geometryCache` (records the window as an anchor, used for the reuse decision).
- Independence: pure functions, no dependency on DOM / WebGL / React, unit-testable in a node environment.
