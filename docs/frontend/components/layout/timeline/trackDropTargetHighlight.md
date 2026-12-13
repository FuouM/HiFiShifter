# trackDropTargetHighlight.ts

Source: `frontend/src/components/layout/timeline/trackDropTargetHighlight.ts`

Timeline · target track drop highlight (independent store).

## Main content

When a Clip is dragged across tracks and the **snap hits**, records "which tracks the pointer currently falls on", for the content-coordinate overlay to draw a whole-row rounded outline.

## Why it is independent of snapHighlight

The snap highlight has **point / line** semantics (time position); the target track outline has **row** semantics (the track where the drop lands). Putting a row into `SnapGuideEntry` would force the snap model to reintroduce row/track semantics. The independent store's lifecycle matches the drag, and it depends on neither React nor the DOM, which makes it easy to unit-test.

## Why there is no tone

The outline means only one thing: **snap locked**. It uses the same origin color as the snap vertical line: two projections of the same fact. It was once split into three colors by move / copy / snap, so "drawing the move color even without snapping" was taken as a normal state; after deleting tone, an outline cannot be produced in the unsnapped case at the type level.

## Difference from the old "vertical lock"

The old implementation snapped among a group of candidate rows, and when the pointer left the row center it still locked the old row; this store only reflects the target track the pointer currently resolves to and takes no part in any drop-point computation.
