# overlapControls.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/overlapControls.ts`

Timeline render kernel · overlap-region control resolution.

## Why it is needed

The kernel's hit testing locates a clip by binary search, taking "the last one with `startSec <= sec`". Inside an overlap region this is **always the later** clip. As a result:

- The later clip's left edge is **reachable** (it falls exactly at the left edge of the overlap region) ✓
- **The earlier clip's right edge and fade-out control are completely unreachable** ✗ (pressing there hits the later clip's body; the user cannot grab the earlier clip's right edge at all)

The old implementation solved this with a separate DOM layer (`OverlapEditLayer`, `z-200`): inside the overlap region it provides **by position** the controls of both sides:

- the left edge of the overlap region → the later clip's left edge + its fade-in control;
- the right edge of the overlap region → the earlier clip's right edge + its fade-out control.

This module moves this "resolve by position" rule into a pure function, so the kernel can rewrite the result after general hit testing.

## Decision priority

Consistent with the DOM stacking order of the old implementation (the ones **pushed later are on top**, so here they are assigned in the same order as overrides, and the last hit wins):

1. Clip edges (a 10px band inward into the Clip, **full row height**) have the highest priority: the endpoint of a fade envelope line often coincides with the edge of the adjacent clip; in that case it must be judged an edge, otherwise a user who wanted to trim shorter would change the fade length instead;
2. Fade envelope lines / region-edge vertical lines come second.

## Geometry source

The fade hit areas reuse `fadeTargets` (internally going through the old implementation's `buildFadeHitTargets`, pixel-identical with the drawing side). The clip-edge hit band extends inward into the Clip, with its width shared with general hit testing via `inwardEdgeWidthPx`; it no longer takes half on each side centered on the boundary.
