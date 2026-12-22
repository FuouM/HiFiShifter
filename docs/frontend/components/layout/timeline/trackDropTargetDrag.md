# trackDropTargetDrag.ts

Source: `frontend/src/components/layout/timeline/trackDropTargetDrag.ts`

Timeline · drag target track resolution (pure function).

## Main content

Resolves "which clips this drag moved, where they came from, whether they land on the new-track sentinel, and whether at this moment they are **pinned by the drag-origin snap**" into the payload for the target-track outline.

## Why the criterion is originPinned and not "is there a snap hit"

The outline expresses "this trip only changed the track, the time did not move". But the hit candidates of `snapTimelineDetailed` are the whole timeline snapping system (grid / adjacent Clip edges / playhead / selection markers / sample rate / loop boundaries): as long as snapping is on, a cross-track drag almost **always** hits one of them, so the outline is almost always lit. This is what the user reported as "whenever there is any snap it gets highlighted".

The criterion the user wants is "the dragged Clip is snapped back to **its own original position**". That is exactly the domain of `resolveClipOriginSnap().active` (cross-track + horizontal drift within the 24~32px threshold), and also exactly the trigger condition of the vertical alignment line `publishClipOriginSnapHighlight`. The criterion, the snap and the alignment line share a source: **the outline and the vertical line are two projections of the same fact** and must appear and disappear together.

## Why there is no longer a `snapped` parameter

Apart from feeding the outline it had no consumer at all (the drop point is decided separately by `applyKernelEditDelta`). Deleting it makes "using the wrong criterion" impossible at the type level.

## Boundary

It only decides "which existing tracks should be outlined"; it takes no part in snap computation, row hit testing or deciding the drop point.
