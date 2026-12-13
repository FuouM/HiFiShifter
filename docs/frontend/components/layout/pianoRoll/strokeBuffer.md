# strokeBuffer.ts

Source: `frontend/src/components/layout/pianoRoll/strokeBuffer.ts`

The **absolute-frame** buffer of a stroke: frees "the stroke being drawn" from "the index array of the parameter window".

## What this module solves

The parameter editor's real-time preview (live override) was previously **addressed by window index**: the overlay layer was a copy of `paramView.edit`, writing relied on inverting "absolute frame → index" (`f = startFrame + i·stride`), and committing sliced the window and then looked up frame by frame. The window thereby became the stroke's coordinate system — while the window is **backend-driven**: scrolling, zoom, `paramsEpoch`, pitch analysis completion — any of these replaces it.

So two patches grew along the chain:

- **Freezing fetches** during a stroke (`liveEditDeferral`), otherwise a window change would make the trail being drawn vanish;
- The upper bound of edge scrolling was hard-clamped to "the end of the fetched window", otherwise "the commit would be written into the backend, yet nothing would appear on screen".

Together the two patches are exactly the user-reported defect: **with the draw tool dragged to the horizontal edge for auto-scroll, after scrolling a certain distance the parameter line stops updating**. The "certain distance" is that clamped upper bound; and once the clamp is bypassed (the user wants to draw a long line), the commit **writes the part outside the window as 0** — it looks up `pv.edit[i]`, which is 0 when out of range, while the `present` bitmap declares "I modified all these frames".

## Invariant

> **A stroke's coordinates are absolute frames; the window is only a projection.**

The buffer recognizes only frame numbers, so changing window, stride or snapshot does not affect it. When the rendering layer wants "a dense array for some window", it calls {@link StrokeBuffer.project}, and when committing it uses {@link StrokeBuffer.segments}. `liveEditDeferral` and the "scroll clamp" disappear with it — they were patching this coordinate system all along.

## Storage

Ordered, non-overlapping, merged **contiguous runs** ({@link StrokeRun}). The common path (continuous strokes to the right) is O(1) amortized append: the in-run array has headroom and can grow in place on both sides; only genuine backtracking, erasing or merging with old runs takes the general path of "rebuild the affected interval", with cost proportional to the number of affected frames — not to the window size or the total stroke length (the latter would degrade to O(n²), which is why one cannot simply "rebuild the whole run on every write").

Memory bound: drawing for 10 minutes at a 5 ms frame period = 120,000 numbers ≈ 1 MB. Beyond {@link MAX_STROKE_FRAMES} it stops accepting new frames and sets {@link StrokeBuffer.truncated}, for the caller to notify once — silent dropping is worse than truncation: the user would think that stroke took effect.
