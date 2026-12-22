# render.ts

Source: `frontend/src/components/layout/pianoRoll/render.ts`

PianoRoll render module · Canvas2D main-canvas layer

## Contents

Responsible for the Canvas2D drawing on the parameter editor's main canvas: tick lines of non-pitch parameters, selection blocks, curve layers (reference lines / Clip source pitch / secondary parameters / original and edited curves / selection highlight / clipboard preview), morph handles and the center hint text.

## Purpose

This module is the **residual Canvas2D path**: grid, piano keyboard geometry, axis text, axis canvas, playhead and curves have all moved to GL (their respective `skip*` inputs are always `true` in production). This file keeps only drawing not yet migrated, or serving as the fallback when GL is unavailable.

## Relationship to other modules

- Upstream: `PianoRollPanel.drawRef.current` (the only production caller).
- Colors: `./colors` (shares the same table with the GL layer, preventing color divergence between the two modes).
- Coordinates: `secToViewportPx` of `../renderKernel/timelineAxis` is the **only** horizontal projection source.

@module render
