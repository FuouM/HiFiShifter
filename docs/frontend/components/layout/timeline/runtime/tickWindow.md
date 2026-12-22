# tickWindow.ts

Source: `frontend/src/components/layout/timeline/runtime/tickWindow.ts`

Shared constants and buffer formula for the tick window.

## Why a separate module

These values are referenced in four places:

- **Generating ticks**: `buildTimelineTicks` generates with a buffer added to the window;
- **Taking the tick window**: `tickAxis.createTickAxis` builds the axis from the quantized anchor;
- **Ruler slicing**: `TimeRulerMarks` slices the visible part out of the tick array;
- **Kernel scroll commit**: `timelineKernelHost` decides how often the horizontal position is committed back to React.

Previously these were four separately hard-coded literals/formulas, and the **constraint relationship** among them, "the commit dead zone must be absorbed by the window buffer, otherwise part of the visible range will have no ticks", was expressed nowhere and locked by no test. If any one of them were changed (for example raising the commit step to save re-renders), the ruler would show blank segments after scrolling or zooming, and the symptom would appear only at specific zoom values and disappear after a scroll, which is very hard to attribute.

After consolidating in one place the constraint becomes structural: the kernel's commit step and the window buffer reference the same `TICK_WINDOW_LAG_PX`, and `buildTimelineTicks.windowing.test.ts` pins "lag ≤ buffer" as an invariant.

## Dependency convention

This module **imports no other module**, so it can be referenced from the four places above without creating circular dependencies (there is an existing mutual reference between `buildTimelineTicks` ↔ `tickAxis`).
