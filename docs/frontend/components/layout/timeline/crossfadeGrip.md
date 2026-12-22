# crossfadeGrip.ts

Source: `frontend/src/components/layout/timeline/crossfadeGrip.ts`

Geometry of the crossfade "intersection grip".

## Main content

Finds the **true curve intersection** (not the intersection of the lines joining the endpoints) of the previous clip's fade-out envelope and the next clip's fade-in envelope inside the overlap region.

## Purpose

The intersection grip (dragging it = moving the previous clip's right edge and the next clip's left edge together, keeping the overlap length unchanged) must sit at the crossing the user **sees**. The canvas draws curves (sine / exponential / scurve, etc.) with `fadeGainIn` / `fadeGainOut`. Intersecting the two endpoint chords would be clearly off on the Y axis. Here the intersection is solved precisely by bisection.

## Relation to other modules

- Consumers: the old implementation's `OverlapEditLayer` (DOM hit layer) and the kernel's overlap-region resolution (`kernel/interaction/overlapControls`). It is a shared module so both use the **same geometry**. Two implementations would drift, and the drift shows up as "the grip is drawn here but can only be grabbed over there".
- Dependency: `hostFadeDisplay.visualFadeGain` (the **same** evaluator as the drawing side).
- Independence: pure function, no DOM / React dependency.
