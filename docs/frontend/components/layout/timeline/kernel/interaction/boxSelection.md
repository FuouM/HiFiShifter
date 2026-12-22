# boxSelection.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/boxSelection.ts`

Timeline render kernel · box-selection geometry.

## Main content

Provides normalization of the box-selection rectangle (independent of drag direction) and the test "does the clip fall inside the box".

## Purpose

The kernel's track area has no DOM content layer, so box selection must be derived by geometry. This module does only the **geometry**. The merge semantics of the selection (whether to keep the existing selection, primary-modifier toggling) reuse the existing `useTimelineSelectionRect.computeTimelineRectSelection`: writing the merge rule twice would make "box select with a modifier" behave differently in the two rendering modes.

## Relation to other modules

- Upstream: the `box-select` gesture of `host/timelineKernelHost` calls it every frame.
- Downstream: the callback hands the list of hit clip ids to the React side for merging and committing.
- Independence: pure function, no DOM / React dependency, directly unit-testable.

## Design constraints

1. The rectangle is always **normalized** (`left <= right`, `top <= bottom`): the user may drag from bottom-right to top-left, and if each place compared start and end itself the decision would scatter into four direction branches.
2. Intersection uses a **closed interval** (touching counts as a hit): consistent with the feel of drag selection. When the box just covers a clip edge, the user expects it to be selected.
