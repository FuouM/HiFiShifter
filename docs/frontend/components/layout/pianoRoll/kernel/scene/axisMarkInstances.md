# axisMarkInstances.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/scene/axisMarkInstances.ts`

Parameter editor kernel · value-axis tick instance building (pure functions)

## Contents

Computes the **tick lines** of the left value axis (non-pitch parameters) as rect instances in viewport coordinates, plus the **label text** of each tick (the text itself is drawn by the glyph pipeline, see `pianoRollGlyphs`).

## Purpose

Value-axis ticks are a static layer: they change only with the parameter and the value-range viewport, and neither playback nor horizontal scrolling affects them. Once moved to GL in phase 2, playback frames only need to redraw the playhead.

## Correspondence with render.ts

- cents branch → `render.ts:507-562`
- formant branch → `render.ts:563-586`
- degrees branch → `render.ts:587-613`
- fallback (nice step) → `render.ts:614-628`

## Why "step selection" is extracted

The original implementation inlined the candidate step table and the selection loop in four branches, and **the GL side must make exactly the same choice** — otherwise the two paths would have different tick density. The selection logic is consolidated in this module, shared by Canvas2D and GL, preventing divergence.

## Relationship to other modules

- Upstream: called by `pianoRollKernelHost` when geometry changes; `render.ts` reuses `resolveAxisStep`.
- Downstream: instance buffer (`writeFlatInstance`) → WebGL2; label text → glyph pipeline.
- Independence: pure functions, no dependency on DOM / WebGL / React.
