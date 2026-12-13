# fadeTargets.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/fadeTargets.ts`

Timeline render kernel · fade hit targets.

## Main content

Decides whether a point falls into the fade hit area of a clip (envelope-line small blocks / region-edge vertical line), and tells which side (fade-in / fade-out) was hit.

## Purpose

The old implementation's `FadeHitLayer` (inside `ClipItem`) provided "the drawn line is the control" for **every clip**: anywhere along the envelope line it could be grabbed and dragged to adjust the length. The kernel originally had only the **corner small squares** (`fade-in-corner` / `fade-out-corner`) to grab: the middle of the curve of a long fade could not be grabbed at all, and the user could only try their luck on the small square at the top corner.

## Relation to other modules

- Geometry source: `buildFadeHitTargets` from `timeline/fadeHitTargets` (it guarantees pixel-identical results with the drawing side `drawFadeCurveStroke`, which is the precondition of "what you see = what you can click").
- Two consumers: the kernel's general hit testing (this module) and overlap-region resolution (`overlapControls`, which additionally clips the hit area to the overlap region). Both share the same geometry, avoiding drift between two implementations.
- Independence: pure function, no DOM / React dependency.

## Coordinate system

`clipLeftPx` / `contentX` are both **content coordinates** (consistent with the input of `buildFadeHitTargets`), and `localY` has the **row top** as 0 (converted inside the function to a position relative to the body).
