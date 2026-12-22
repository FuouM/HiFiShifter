# clipHeaderLayout.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/clipHeaderLayout.ts`

The visual layout of the timeline Clip header.

## Overlap semantics

When clips on the same track overlap, the later Clip's header is shown above the overlap region; the earlier Clip lays out its text only within its uncovered width. The earlier clip's name and the dB / rate information on the right must move left as a whole and be truncated; they must not extend into the overlap region and be covered by the later block face.

## Why a pure function

Drawing, hit testing and inline-edit positioning all use this one result. If each of the three computed the boundary on its own, drift would appear sooner or later: "the text has moved left, but the click area is still where it was".

## Coordinate system

All values are coordinates relative to the clip. `trailingOverlapPx` is measured from the right edge leftwards; the returned `visibleRightPx` is the first x covered by a later Clip.
