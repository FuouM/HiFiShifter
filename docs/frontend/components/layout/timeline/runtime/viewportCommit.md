# viewportCommit.ts

Source: `frontend/src/components/layout/timeline/runtime/viewportCommit.ts`

The viewport commit criterion (kernel → React).

## Why it must be a separate, testable module

The ruler's **tick window** is generated on the React side from `(pxPerSec, scrollLeft)` (`tickAxis` in `useTimelineState`), while the **screen position** is decided by the kernel viewport (the transform of the ruler content layer and GL are both drawn by it). The two must be the **same** viewport pair:

- Committing only the position and not the zoom ⇒ React gets "new zoom + old pixel position". The same pixel value corresponds to a completely different time under the new zoom, so the anchor of the tick window is misaligned: some segment of the ruler has neither tick lines nor text (the user-reported "ruler text flickers / disappears while zooming").
- Committing only the zoom and not the position ⇒ the same, in the opposite direction.

So the criterion puts `pxPerSec` and `scrollLeft` in **the same commit**: if either changes, the whole pair is committed. That way "the kernel changed the zoom ⇒ React receives the paired viewport in the same frame" is a **structural** guarantee, and a newly added viewport-change path can no longer miss one of the two.
