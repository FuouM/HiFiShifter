# timelineAxis.ts

Source: `frontend/src/components/layout/renderKernel/timelineAxis.ts`

Unified timeline coordinate projection (TimelineAxis)

## Main content

Defines the timeline's only coordinate projection object `TimelineAxis`, and all the time↔pixel conversion functions under that projection. In the whole frontend the multiplication "time × pxPerSec" is allowed to appear only inside this file.

## Purpose

Provides grid, ruler, clip body canvas, waveform and playhead with **one and the same** scale and position baseline, eliminating the misalignment caused by each layer converting on its own. The historical problem: the waveform used "divide first, multiply after" `(t − s/p)·p` while the other layers used "multiply first, subtract after" `t·p − s`, and the two are not equivalent under IEEE754; and each layer had different rounding and minimum-width rules. See `docs/plans/2026-08-29-timeline-unified-axis-design.md` for details.

## Relationship with other modules

- Producers: `TimelinePanel` / `PianoRollPanel` construct the axis at render time from the current pxPerSec, scrollLeftPx, scrollTopPx, viewportWidthPx and dpr, and pass it down; the snapshots of `timelineViewportBus` / `pianoRollViewportBus` rebuild the axis after overriding scrollLeftPx / pxPerSec during scrolling.
- Consumers: `runtime/timelineCanvasModel.ts` (clip geometry), `waveform/sceneBuilder.ts` (waveform geometry), `BackgroundGrid` / `TimeRuler` (ruler and grid) and the Piano Roll main canvas (`PianoRollPanel` / `pianoRollViewportBus`, etc.). The old consumer `TimelineSurface.tsx` (playhead) has been deleted along with the old rendering path, and its playhead is now drawn by the kernel.

## Mandatory constraints (review checklist)

1. No layer may directly read pxPerSec / scrollLeft to multiply or subtract; everything goes through this module.
2. Never restore seconds with `scrollLeft / pxPerSec` — this was one of the root causes of historical misalignment. When a seconds interval is needed for visibility culling, use `viewportStartSec()` / `viewportEndSec()`.
3. Pixel positions and line widths must be aligned to the device-pixel grid via `snapPx()` / `strokePx()`.
4. The axis accepts only "drawing coordinates"; native DOM coordinates are converted only at the measurement boundary.
