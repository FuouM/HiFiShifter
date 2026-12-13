# hitTest.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/hitTest.ts`

Timeline render kernel · hit testing.

## Main content

Converts "the pointer position in content coordinates" into project time and decides the hit track and clip zone (header / body).

## Purpose

The new kernel's track area has **no DOM content layer at all**, so hits must be derived by geometry. This module is where the invariant "what you see = what you can click" lands: the geometry constants share a source with the drawing side (`rowHeight`, `pxPerSec`, `CLIP_HEADER_HEIGHT`), so there is no drift between a DOM hit area and the canvas visuals.

## Relation to other modules

- Upstream: the kernel host calls it when a gesture starts (see `host/timelineKernelHost`).
- Downstream: the gesture state machine enters the "select / drag / seek" branches according to the hit result.
- Independence: pure function, no DOM / React dependency, directly unit-testable.

## Design constraints

1. Clips within a track are in **ascending** `startSec` order (guaranteed by the caller). After narrowing the start range by binary search, the topmost layer is chosen by layer among the segments that still cover the point, to avoid missing an earlier long clip.
2. Hit testing uses a **half-open interval** `[startSec, startSec + lengthSec)`: for two adjacent clips that touch exactly, only the right one is hit at the boundary, consistent with the DOM stacking order of the old implementation.
