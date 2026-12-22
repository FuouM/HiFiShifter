# pianoRollGlyphs.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/glyph/pianoRollGlyphs.ts`

Parameter editor kernel · glyph rendering adapter

## Contents

Connects the text the parameter editor needs (keyboard note names, value-axis tick labels, the canvas-center hint text) to the timeline kernel's glyph pipeline, which **already exists but was not wired up**: rasterizer (offscreen Canvas2D → glyph atlas) + layouter (per-character measurement + truncation) + quad builder + GL program.

## Purpose

Phase 2 moves all `fillText` to GL. Text changes from "calling `ctx.fillText` every frame" to "rasterize glyphs into the atlas once, then only submit quads each frame", so playback frames no longer re-lay-out text.

## Semantic alignment with Canvas2D (the most error-prone part of this module)

The vertical positioning of `fillText` depends on `ctx.textBaseline`, whereas the glyph pipeline uses "slot top-left" semantics (`textBaseline = "top"` when rasterizing). The conversion between the two is this module's core duty:

- Canvas2D `textBaseline = "top"`: y is the **top of the em box**.
- Canvas2D `textBaseline = "middle"`: y is the **middle line of the em box**.
- Glyph pipeline: `originY` is the **slot top**, slot height = `font size × GLYPH_LINE_HEIGHT_RATIO` (1.2), and the glyph ink lies inside the em box at the top of the slot (i.e. `[slot top, slot top + font size]`).

Therefore:

- aligning `"top"` → `originY = y`
- aligning `"middle"` → `originY = y − font size / 2` (the em box middle line aligned to y)

All of the parameter editor's `fillText` calls use `"middle"`, so these two cover existing needs.

## Relationship to other modules

- Upstream: `pianoRollKernelHost` builds text quads and uploads them when geometry changes.
- Lateral: reuses `renderKernel/glyph/*` and `renderKernel/gl/glyphProgram`.
- Independence: apart from measurement / rasterization depending on Canvas2D, no DOM coupling; in a DOM-less environment `createPianoRollGlyphs` returns null and callers skip text (no crash).
