# gridInstances.ts

Source: `frontend/src/components/layout/timeline/kernel/scene/gridInstances.ts`

Timeline render kernel · grid instance building.

## Main content

Clips the tick array (the strong / weak grid lines produced by `buildTimelineTicks`, whose `contentPx` is already in content coordinates) to the **build window** and converts it into flat rectangle instances: vertical line positions are snapped to the device pixel grid, the line width is converted by physical pixels (weak line 1 physical pixel, strong line 2 physical pixels), and the vertical direction covers `[0, contentBottomPx]`.

## Purpose

The grid of the single WebGL2 renderer is drawn by "a batch of solid rectangle instances + one draw call", replacing the existing SVG path rebuild. The geometry is produced in **content coordinates**, independent of the viewport (no viewport clipping in the vertical direction), so a scroll frame only needs to update the `u_viewOrigin` uniform and **does not need to rebuild the geometry**. This is where "scroll with zero redraw" lands on the grid layer.

## Relation to other modules

- Upstream: the caller (the host view) calls this module with the tick array produced by `buildTimelineTicks`, and is responsible for computing the build window as "viewport ± horizontal margin" (this module only clips within the window).
- Downstream: the FLAT mode of the GL renderer writes `FlatInstance[]` into the instance buffer.
- Independence: no DOM / React dependency; ticks are received through a minimal structural interface (`GridTickLike`), structurally compatible with `TimelineTick` but with no compile-time coupling.

## Design constraints (aligned with the old implementation, review checklist)

1. The vertical extent is always `[0, contentBottomPx]` and is **not clipped by the viewport**: clipping would make the geometry change with scrolling and break "scroll with zero rebuild". The off-screen part is clipped by GPU rasterization at negligible cost.
2. The line width is in **CSS pixels** (weak 1 / strong 2), the same source as the SVG `strokeWidth` of the old implementation. **Do not** change it to physical pixels: on Retina (dpr=2) it would be only half as thick as the old implementation and look clearly thin.
3. **Centered** semantics: rectangle left edge = `x − width/2`, corresponding to the centered stroke (`crispEdges`) of the old SVG implementation. The left edge is still snapped to the device pixel grid (`round(left × dpr) / dpr`), ensuring the line width is always an integer number of physical pixels.
4. On top of the color, an overall opacity is layered (the `opacity` attribute of the old SVG implementation, default 0.9): taking only the color alpha would look slightly brighter.
