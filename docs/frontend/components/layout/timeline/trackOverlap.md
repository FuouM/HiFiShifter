# trackOverlap.ts

Source: `frontend/src/components/layout/timeline/trackOverlap.ts`

Timeline · clip leading-overlap computation.

## Main content

From a set of clips, computes each clip's overlap duration (seconds) in "its own left leading area", and the comparison function that decides the clip render order.

## Purpose

The overlap region needs an equal-weight visual blend so that a later-drawn clip does not completely cover the previous one, so it is necessary to know how much of each clip's left side is covered by preceding clips. The render order (`startSec` ascending, same start by id lexicographic order) decides which clips count as "preceding", so the two functions must be kept together.

## Why a separate module

It was originally defined in `TrackLane.tsx` (the old track DOM component). After the old render path was removed, the `TrackLane` component was deleted, but this function is **still used**: `TimelineWaveformSurface` (the waveform layer, mounted by the kernel view `TimelineKernelView` itself, and the only mount point in kernel mode) imports it and hands `leadingOverlapSecByClipId` to `waveform/sceneBuilder` to compute the equal-weight blend of the overlap region. It is therefore split out of the component file, to avoid "deleting a component and deleting live code along with it".

## Performance constraint

This function reruns on **every row crossed by vertical scrolling** because rows are rebuilt (see `TimelineKernelView.handleVisibleRowsChange`), so it must be O(n log n) rather than O(n²), and the comparator must not go through `localeCompare`. See the notes of the two functions for details.

## Relation to other modules

- Upstream: `TimelineWaveformSurface` passes in `ClipInfo[]`.
- Downstream: pure computation, returns `clipId -> overlap seconds`, with no side effects and no DOM / React dependency.
