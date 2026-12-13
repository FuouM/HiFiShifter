# timelineViewportAccess.ts

Source: `frontend/src/components/layout/timeline/hooks/timelineViewportAccess.ts`

## Main content

Consolidates the operations strongly tied to the **scroll carrier**, "read the viewport rectangle / read the scroll position / read the viewport width / write the horizontal scroll position / atomically write zoom + scroll", into one unified interface. `ScrollKernel` provides the ground truth (`kernelHostRef`; the kernel is the viewport source of truth).

## Purpose

A lot of logic in the panel is independent of the rendering mode and only lacks an injectable viewport source: converting the drop point of dragged-in material, auto-scrolling, focusing the playback cursor, parameter-editor view sync. This module consolidates "where the viewport comes from" in one place instead of scattering it over every call site.

## History (do not delete)

This module was originally a **mode-agnostic** adapter with two internal implementations: the old native scroll container (`scrollRef`, where the browser maintains `scrollLeft`) and the kernel (`ScrollKernel` self-drawn scrolling). The old implementation was deleted with the "render kernel is the only path" rework, so **only the kernel implementation remains** now. `scrollRef` has no JSX mount point any more (`scrollRef.current` is always `null`); it is kept only so as not to widen the footprint of this change. The notes about the "old implementation" in "Conventions" below are historical record.

## Relation to other modules

- Upstream: `TimelinePanel` builds a **stable** instance from `scrollRef` + `kernelHostRef` (rebuilding it on every render would make downstream hooks' effect dependencies jitter and re-register listeners repeatedly).
- Downstream: `useTimelineDragDrop` (drop point), `useTimelineEventHandlers` (keyboard zoom / focus playback cursor), and `TimelinePanel`'s auto-scroll frame callback.
- Dependencies: `runtime/nativeScrollApply` (the old implementation's read-back after write) and the public handle type of the kernel host.

## Conventions

1. `setScrollLeft` returns the **value that actually took effect**: read back after clamping by `ScrollKernel`. Callers must not use the requested value as the effective value; otherwise layers that follow the viewport would be misaligned with the real viewport.
2. This module **does no clamping**: clamping belongs entirely to `ScrollKernel` (see the "clamp only once" constraint in the scrollKernel file header).
3. In kernel mode `getViewportWidth` takes the host's cached measured value (O(1), triggers no layout), so it is safe to call in per-frame paths (auto-scroll).
