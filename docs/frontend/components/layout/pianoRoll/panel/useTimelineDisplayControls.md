# useTimelineDisplayControls.ts

Source: `frontend/src/components/layout/pianoRoll/panel/useTimelineDisplayControls.ts`

**Derived values** for the ruler and time display: ticks, the time-format context and "copy playhead time".

Switching the time unit and readout position is not here: they connect the session slice directly through the context menu's shared builder (`timeline/timeContextMenu`), so the two panels cannot each write their own copy.

## Why a separate hook

This group was originally seven bindings at the tail of the model, all derived from the same session slice (BPM / time signature / grid / Tempo Map / time unit), and none reads or writes the panel's other state. They were previously scattered between the tool icons and the return object, reading as if "put here for convenience".

## Ticks and grid share a source

`timelineTicks` is the **only** source of ruler ticks and background grid lines, and goes through the same `buildTimelineTicks` as the timeline panel; the ticks of the two panels are therefore strictly derived from the axis projection.

## Ownership unchanged

Session state and dispatch still belong to the panel; here only the seven declarations are moved into the sub-hook: call site, hook order and dependency arrays all stay in place.
