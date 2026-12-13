# kernelEditSet.ts

Source: `frontend/src/components/layout/timeline/hooks/kernelEditSet.ts`

Kernel edit gestures · participant-set resolution (pure function).

## Main content

Resolves "the anchor clip given by the kernel callback + the panel's multi-selection + group state" into **which clips this edit actually acts on**, and converts the "anchor displacement" into the absolute geometry of each participant.

## Purpose

In the old implementation, drag / trim / fade were expanded into the participant set in place inside DOM events by `useClipDrag` and `useEditDrag` (multi-selection + group expansion), so one gesture moved the whole group at the same time. The kernel's gestures call back only with the displacement of the **anchor clip**. Without expanding it here you get "multiple clips selected but only one moved" and "clips in the same group do not move together". That is a data-semantics error, not just a missing visual.

## Relation to other modules

- Upstream: `TimelinePanel`'s kernel gesture callbacks (drag / trim / fade / snap offset).
- Dependency: group expansion from `./useGroupExpansion` (the same implementation as the old one, to avoid rule divergence).
- Independence: no React / DOM / Redux dependency, directly unit-testable.

## Rules aligned with the old implementation (item by item)

1. Starting point of the participant set: when the hit clip is **in the multi-selection**, the whole multi-selection is used; otherwise only itself (same source as the old `useClipDrag`).
2. Group expansion: when `ignoreGrouping` (global "ignore grouping") is true, no expansion; groups with linking disabled (`disabledGroupIds`) are also not expanded. **Fade / gain gestures deliberately do not expand groups** (the old `useEditDrag`'s `supportsGroupExpansion` explicitly excludes fade_in / fade_out / gain); this is decided by the caller's `expandGroups`.
3. Horizontal clamp: the start is not earlier than 0 (`Math.max(0, …)`).
4. Cross-track: first compute, from the **topmost and bottommost tracks of the selection**, the track-offset interval available to the whole group (`computeTrackMoveBounds`, the same implementation as the old one), clamp the **single offset shared by the whole group** into the interval, then apply it to each participant: each participant moves by its own initial track index + the same offset. It is **not** each participant individually clamped to `[0, track count − 1]`: that way the out-of-bounds amount at the two ends of the track list differs per member, members would first be squeezed onto the same track, and the group's relative track layout would be flattened (the old implementation keeps the layout through "one offset for the whole group").
