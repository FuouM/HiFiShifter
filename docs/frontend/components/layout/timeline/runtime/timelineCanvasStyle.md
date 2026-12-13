# timelineCanvasStyle.ts

Source: `frontend/src/components/layout/timeline/runtime/timelineCanvasStyle.ts`

Timeline Clip visual style and text label computation.

## Main content

- Computes the visibility, width and coordinates of the various badges / labels in the Clip header.
- Generates display text and font size / width from data such as gain / playbackRate / name.

## Relation to other modules

- Consumed by `TrackList` / `TimelinePanel` / `ClipRateEditorDialog` (`measureTextWidth` / `normalizedTrackColorCss` / `parsePlaybackRateInput`), `kernel/scene/clipInstances` (`buildTimelineClipVisualStyle`) and the benchmark script. The old consumers `ClipHeader.tsx` and `timelineCanvasRenderer.ts` were deleted with the old render path.
- Depends on `timelineClipHeaderVisibility.ts` to decide which elements are visible at the current width.

## Maintenance notes

- The playbackRate display goes through `formatPlaybackRateLabel` with a unified rule: keep at most 2 decimals, then strip redundant trailing zeros. So 1 → "x1", 1.5 → "x1.5", 1.23 → "x1.23". This avoids "x1.50" with redundant trailing zeros, or "x1.0" which would make users think there is no stretch (bug fix, 2026-06-30).
