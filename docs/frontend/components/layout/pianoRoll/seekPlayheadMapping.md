# seekPlayheadMapping.ts

Source: `frontend/src/components/layout/pianoRoll/seekPlayheadMapping.ts`

Parameter editor playhead seek mapping helpers.

## Contents

Converts a client X coordinate inside the viewport into project time (seconds) and a **parameter frame number**, i.e. the **inverse** of the unified projection.

## Purpose

The semantics deliberately bypass beat conversion (avoiding drag drift caused by BPM changes), and the inverse projection always goes through `viewportPxToSec`: it shares the same axis conversion with the timeline side, avoiding each side implementing `(x + scrollLeft) / pxPerSec` by itself and differing by half a pixel at the boundary.

## Relationship to other modules

- Depends on: `renderKernel/timelineAxis.ts` (the only projection).
- Consumers: `pointerSec` / `pointerFrame` in `usePianoRollInteractions.ts`, and ruler click positioning.
