# FadeContextMenu.tsx

Source: `frontend/src/components/layout/timeline/FadeContextMenu.tsx`

The context menu dedicated to fade-in / fade-out envelopes.

It is completely independent of the clip context menu. It contains **only** the currently focused side's:

1. Seven REAPER shape presets (icon + `data-tooltip` name, selected state highlighted);
2. Curvature slider (AppSlider; supports fractional steps, wheel coarse/fine adjustment and keyboard arrow keys; `onChange` commits live).

When the right-click target is the intersection grip, two columns are rendered: the former is fade-out and the latter is fade-in, each with its own independent shape row and slider.

## Hover tooltip suppression

While the menu is open, a global suppression flag (`HS_FADE_TOOLTIP_SUPPRESS`) is set. When AppTooltipProvider sees it, it no longer shows the fade info tooltip, so the two do not cover each other.
