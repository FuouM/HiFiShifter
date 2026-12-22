# scrollKernel.ts

Source: `frontend/src/components/layout/renderKernel/scrollKernel.ts`

Timeline render kernel · scroll kernel (ScrollKernel)

## Main content

Holds the new kernel's only viewport truth (scrollLeft / scrollTop / pxPerSec / rowHeight), and provides two write entry points: direct scrolling (setScrollLeft / setScrollTop) and anchored zoom (setZoom). Content size is not cached but computed on each read through the injected projectSec / trackCount / viewportHeightPx — adding or removing tracks, changing the project duration, and host resize all need no kernel rebuild.

## Purpose

After self-drawn scrolling replaced the native scroller, the scroll position is no longer maintained by the browser, and the kernel itself must be responsible for the boundaries. This module is the **only place in the kernel that clamps**: values are clamped to [0, maxScroll] on write, and the value read is always the truth, eliminating at the root the historical class of problems where "writing native scrollLeft, clamped by the browser, then read back" led to viewport state inconsistent with rendering (sticky-layer misalignment, zoom-anchor drift).

## Relationship with other modules

- Upstream (input): wheel / self-drawn scrollbar / keyboard / middle-button pan hand normalised pixel deltas to setScrollLeft / setScrollTop / setZoom.
- Downstream (consumers): RenderLoop, SceneBuilder, GeometryStore and HitTestIndex read the viewport from get(), compute the visible window and the viewOrigin uniform from it; changes notify dirty marking through subscribe.
- Independence: during the Spike it references no module under `runtime/` and does not depend on React; this module is a pure TS state container that can be constructed in any environment (including tests).

## Horizontal limit semantics (aligned with the existing implementation)

maxScrollLeft() = **project width** (not "project width − viewport width"), consistent with the semantics of the existing `runtime/timelineScrollRange.resolveTimelineScrollRange`: it allows scrolling the project's right end to the viewport's left edge, so that zoom "anchored on pointer / playhead" works at any zoom level, and the limit changes **continuously** with zoom, without dropping abruptly and jumping at "project width = viewport width". The vertical direction has no such need and uses the standard semantics "content height − viewport height".

## Lifecycle

The kernel holds scroll state and must be **created once with a long lifetime** (the host holds it with a ref / at module level), and must not be rebuilt with React rendering, otherwise the scroll position is silently reset to zero.

## Mandatory constraints (review checklist)

1. Clamping is done once, only in this file; outside code must not clamp again, and must not depend on "reading back the corrected value after a write". After an external boundary (host size / project duration / track count) changes, the host must call reclamp().
2. The reference returned by get() stays stable while fields are unchanged (frozen object + whole replacement on change): downstream per-frame reads produce no allocation, and reference comparison can decide "whether the viewport changed".
3. Subscribers are notified only when the state really changes; wheel sub-pixel noise must not trigger an empty redraw.
