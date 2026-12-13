# VibratoPresetGlyph.tsx

Source: `frontend/src/components/layout/vibrato/VibratoPresetGlyph.tsx`

Waveform thumbnail of a vibrato preset.

## Purpose

Used everywhere a preset name is shown — toolbar button icons, dropdown menu items, list rows of the manager and popups, the drag HUD. Users recognize a preset at a glance from the shape of the thumbnail, without reading each name or recalling "which one is Enka".

## Why SVG and not canvas

A list renders dozens of thumbnails at once: an SVG polyline needs no drawing context and ResizeObserver per row, and the path string can be cached per preset; `stroke="currentColor"` makes it follow the theme color and selected-state color directly.

## Scaling

Scaled to the preset's own peak (same as `previewScaleCents`), not a fixed scale — in a selection scenario "recognizable shape" takes precedence over "comparable depth"; exact amplitude is expressed by tooltip / readout. Depth differences are hinted with line width (1 → 1.6px).
