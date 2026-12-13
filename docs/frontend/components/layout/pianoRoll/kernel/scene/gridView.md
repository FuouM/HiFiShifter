# gridView.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/scene/gridView.ts`

Parameter editor kernel · **live viewport resolution** and content signatures of the GL scene layer.

## Contents

1. `resolveLiveGridView`: from the kernel's vertical truth (`scrollTop`) and the span / value-range bounds provided by the panel, computes **this frame's** viewport center and span;
2. `gridGeometrySignature` / `keyboardGeometrySignature`: **content signatures** of grid and keyboard / value-axis geometry (geometry is rebuilt only when the signature changes).

## Purpose: why resolve the viewport from the kernel rather than use the snapshot the panel wrote

The truth of vertical scrolling is in `ScrollKernel` (`scrollTop`), and **the vertical axis has no channel that writes back to the panel every frame** (horizontal has one: host `onFrame` each frame → panel `scrollLeftRef`). The `center` the panel writes into `PianoRollGridSpec.view` is refreshed only on **React render**, while dragging the vertical scrollbar / middle-button vertical pan / keyboard paging **do not enter React** (the kernel writes `scrollTop` directly). So the snapshot would stay at an old value for a long time, the signature would never change — and geometry would not be rebuilt.

Measured (1920×1200 @dpr2, pitch span=24): kernel center 72 → 79.29 (content displacement about 250px), the center of horizontal lines on the GL canvas was identical pixel for pixel; in the same scene the old Canvas2D path's horizontal lines moved 10px. What the user saw was "drag the vertical scrollbar and the grid/keyboard do not move at all", i.e. the report's "often can't drag".

## Why the signature must contain the **live** center rather than the snapshot center

The signature is the sole criterion for "rebuild geometry or not". Using the snapshot means using a quantity constant during vertical scrolling, degrading the rebuild condition to "rebuild only when React re-renders". With the live center included, vertical scrolling changes the signature → rebuild → lines move accordingly.

## Relationship to other modules

- Upstream: `pianoRollKernelHost` reads the kernel viewport at frame commit and calls this module.
- Downstream: `gridInstances` / `keyboardInstances` / `axisMarkInstances` build geometry from the resolved viewport.
- Conversion reuse: the center ↔ pixel mapping goes through `scroll/verticalValueScroll` (existing implementation); no second ratio formula is written here — that would make the feel diverge between the two render modes.
- Independence: pure functions, no dependency on DOM / React / WebGL; directly unit-testable.
