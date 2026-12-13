# dockDropTarget.ts

Source: `frontend/src/features/dock/dockDropTarget.ts`

Drag drop-target resolution — pure geometry.

The render layer (DockDropOverlay) and the drag logic (useDockDrag) share the functions here: if each side computed it separately, "the highlight seen" and "the actual drop target" would inevitably drift at some sizes, and drift like that is obvious to the user at a glance yet very hard to reproduce or describe.

## Drop rules (aligned with REAPER / VEGAS intuition)

- Pointer in the **central area** of a Zone (more than the sensing band away from all four edges) → merge into that Zone's tab group;
- otherwise drop on the **nearest edge** → split off a new group in that edge's direction;
- pointer in no Zone → the caller decides to float.

The Zone rectangles of tab groups produced by splitting do not overlap (a split is a partition). The root-level edge bands are synthetic Zones deliberately overlaid on the outer edge; where they overlap, the "smallest area wins" rule picks the most specific drop target (see `pickDropTarget`).
