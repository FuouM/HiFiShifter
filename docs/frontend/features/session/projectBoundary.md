# projectBoundary.ts

Source: `frontend/src/features/session/projectBoundary.ts`

Project boundary (duration) solving.

## Main contents

1. `getDynamicProjectSec`: from the clip list, find the end of the last clip;
2. `resolveScrollableProjectSec`: find the project duration used by the **scrollable domain** (the larger of the authoritative value and the clip end).

## Purpose

The horizontal content width / scroll limit of the timeline and the parameter editor are both derived from the project duration. If the two places each took a different source, the synchronization of the shared `scrollLeft` would be clamped by the browser because the limits differ, and permanently misaligned (defect 7: after turning on "sync timeline view" they do not line up and jitter). This module is the **single source**.

## Relation to other modules

- Upstream: `PianoRollPanel` (`dynamicProjectSec`) and `TimelineKernelView` (the `projectSec` fed to `ScrollKernel`).
- Independence: pure functions with no React / DOM / Redux dependency; unit-testable in a node environment.
