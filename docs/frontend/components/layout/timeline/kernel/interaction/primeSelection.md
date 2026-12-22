# primeSelection.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/primeSelection.ts`

Timeline render kernel · selection collapse decision at the start of a drag.

## Main content

`shouldCollapseStaleSelectionOnDrag()`: decides whether, when "a left-button gesture is upgraded to a clip drag", the current multi-selection should be **ignored so that only the grabbed clip moves**.

## Purpose: why it is needed, the root cause of "drag one clip and the clips to its right move too"

The set participating in a drag comes from `multiSelectedClipIds` (see `kernelEditSet.resolveKernelEditParticipants`): as long as the dragged clip and its neighbors are **both** in the set, the whole group moves together. The problem is that the set has two sources, and the user intents behind them are completely different:

1. **Explicit user selection** (box select / primary modifier click / Shift range selection / select all): "I want to operate on these few". Moving the whole group is the **correct** behavior here (both the old implementation and `kernelEditSet.test.ts` define these semantics).
2. **Action-driven bulk fill** (multi-file import / open project / paste / split / copy drag): merely "set the newly produced things as the current selection", which does **not mean** the user wants to drag the whole group. After a multi-file import, several adjacent clips on the same track are in the set, the user casually grabs one of them to drag, and the right neighbor goes with it. This is the defect the user reported. And the multi-selection outline is only 2px (single selection 1px), so they cannot tell they have "selected several".

So the decision must depend on the **selection source** (`selectionIntentional`) and collapse only for source 2. Collapsing by "set size > 1" alone would cut the existing functionality of source 1 (measured: after primary-modifier selecting A and B and dragging A directly, the two that should move together do not); not collapsing at all leaves the defect of source 2 (measured: Shift + drag takes the stale neighboring block along).

## Why the decision sits at "upgrade to drag" rather than "press"

Because Shift is **doubly bound**, and the two bindings belong to different types (see `modifierOperationType` in `features/keybindings/defaultKeybindings`):

- `modifier.clipRangeSelect` (default Shift) = **click** type: range selection, relying on "the anchor of the last click", valid only when a **click** finishes;
- `modifier.clipNoSnap` (default Shift) = **drag** type: temporarily disable snapping while dragging.

If Shift were handled with click semantics at **press**, it would rewrite the range-selection anchor and break the existing behavior "click A first, then Shift-click B"; and if collapsing were skipped because of Shift, Shift + drag would carry the stale set along (confirmed by measurement). At the upgrade to a drag it is already determined that "this is a drag, not a click", the click meaning of Shift no longer applies, and judging by drag semantics only makes both paths correct at the same time.

## Relation to other modules

- Upstream: `TimelinePanel.handleKernelDragPreview` calls it when establishing the gesture origin (it must be earlier than the computation of the participant set, otherwise the first preview has already been computed with the old set).
- Downstream: when the collapse hits, the panel uses `[anchorClipId]` directly as the participant seed.
- Independence: pure function, no DOM / React / Redux dependency, directly unit-testable.
