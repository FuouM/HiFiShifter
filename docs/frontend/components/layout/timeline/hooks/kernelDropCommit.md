# kernelDropCommit.ts

Source: `frontend/src/components/layout/timeline/hooks/kernelDropCommit.ts`

Timeline render kernel · drag drop-target resolution (pure function).

## Main content

Resolves the `targetTrackId` given by the kernel gesture callback into the triple needed to commit: whether to create a new track, the track offset relative to the anchor, and the target track index.

## Purpose

The kernel drag callback returns the drop point to the panel as `targetTrackId` (the `NEW_TRACK_SENTINEL` sentinel when dragged below all tracks). **The preview branch and the commit branch must use the same resolution.** In the original implementation the preview branch faithfully computed from `args.targetTrackId`, while the commit branch hard-coded `dropToNewTrack` / `trackOffset` to `false` / `0`. So "the ghost preview could reach the new track and other tracks, but the commit always stayed on the original track". Two copies are bound to diverge; this module is the only source.

## Relation to other modules

- Upstream: `TimelinePanel`'s `handleKernelDragCommit` (copy branch and move branch).
- Downstream: `copyClipsFromDrag` resolves the target track from `dropToNewTrack` / `trackOffset`.
- Independence: pure function, no React / DOM / Redux dependency, unit-testable in a node environment.

## Design constraints

1. When the drop target is not in the track list **and is not the sentinel**, it is treated as "fall back to the original track" (`trackOffset = 0`). This covers a finger/pointer landing outside the track area and also abnormal input such as duplicated ids.
2. When the anchor index is invalid (< 0, for example the clip's track has been deleted), it does not cross tracks, to avoid throwing the clip onto another track with a meaningless difference.
