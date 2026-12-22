# sceneRebuildPolicy.ts

Source: `frontend/src/components/layout/timeline/kernel/input/sceneRebuildPolicy.ts`

Timeline kernel · decision for rebuilding the scene (GPU geometry).

## Main content

`shouldRebuildScene()`: consolidates all conditions of "should this frame rebuild the grid / row separators / clip instances" into one pure function.

## Purpose: why it must be extracted

The host's drawing path (WebGL2 + container measurement) cannot be constructed in vitest in a node environment, and this decision **happens to hide a load-bearing invariant that once went wrong**:

> The row height in the criterion must come from the same source as the row height **used to build the geometry**.

The geometry is built with the kernel row height (`view.rowHeight` of `ScrollKernel`), but historically this compared the **React mirror row height** (`data().rowHeight`). The two differ in the frame where the kernel goes first: the kernel changes the row height in that very frame, while the mirror has to wait for the next commit. That frame was thus judged "no rebuild needed", and `draw()` redrew one frame with **old-row-height geometry** and the **new viewport offset**. What the user saw is "a vertical twitch after vertical zoom" (when anchored on the pointer, the row number at the pointer was computed as `anchorRowUnit × new/old`, and the error grows linearly with the pointer's row number). Extracting it for a unit test is what pins down the invariant "the criterion does not include the React mirror" (the same pattern as `scrollEcho`, `wheelZoomIntent`, `verticalZoomSettle`).

## Relation to other modules

- Upstream: the host's `ensureScene` calls it every frame; the scalar inputs are read fresh at the call site.
- Downstream: when true, the host calls `rebuildInstances`.
- Independence: pure function, no DOM / React / GL dependency.
