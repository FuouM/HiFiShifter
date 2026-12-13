# colors.ts

Source: `frontend/src/components/layout/pianoRoll/colors.ts`

Parameter editor (Piano Roll) theme color table

## Contents

Centrally defines all colors of the parameter editor canvas: keyboard area, grid lines, piano background (black-key row bands), scale highlight, curves, overlay text and playhead, for a dark and a light theme.

## Purpose

These colors were previously **inlined** in `drawPianoRoll` in `render.ts`. From phase 2 the same palette is consumed by two render paths (Canvas2D detail layer, GL static layer); inlining would immediately risk "two palettes evolving separately", and color divergence shows up as "some layer's color differs slightly between the two modes", which is very hard to attribute. Hence it is extracted as a single source.

## Values are not necessarily literal colors: they may be CSS variables

{@link PLAYHEAD_COLOR_TOKEN} is `var(--qt-playhead)`, shared by both themes. The playhead must match the timeline ruler (same variable); hard-coding a literal would make the two diverge as soon as the user changes the theme color (this actually happened). Therefore **consumers must normalize first**: GL uses `parseRgbaColor(normalizeCssColor(css))`, and Canvas2D's `strokeStyle` must also go through `normalizeCssColor` (it does not parse `var(...)` either, and invalid values are **silently ignored** rather than raising an error).

## Relationship to other modules

- Upstream: `drawPianoRoll` in `render.ts` (Canvas2D path; scale highlight has been moved out, only non-grid layers remain) and `PianoRollPanel` when building the grid input of the GL scene layer.
- Downstream: `PianoRollPanel.buildGridSpec` converts this table's CSS colors to numeric RGBA via `parseRgbaColor` and hands them to `kernel/scene/gridInstances` to build GL instances (including black-key row bands and scale-highlight accent lines); `PianoRollPanel.resolvePlayheadRgba` additionally takes `playheadLine` for the GL overlay playhead (variables resolved via `normalizeCssColor`, cached).
- Independence: pure functions + constants, no dependency on DOM / React / WebGL (variables are just strings; resolution is the consumer's job).
