# scrollCommit.ts

Source: `frontend/src/components/layout/timeline/scrollCommit.ts`

Timeline kernel · quantized commit of the track header's "windowed scroll position".

## Main content

Gives the **commit step** of the `scrollTop` used for row windowing of the track header (`TrackList`), and the decision of "is it worth committing this frame".

## Purpose: why it is needed, the root cause of the residual stutter in vertical dragging

In kernel mode the track header container is mirror-written back every frame, so its native `scroll` event fires **every frame**. Calling `setListScrollTop(el.scrollTop)` directly in the event handler would make `TrackList` re-render once per frame.

Measured (1920×1200, 80 steps dragging the vertical scrollbar):

- React committed **130 times** (about once per frame);
- After blocking that event the commits dropped to **1**, the maximum frame time went from **49.9ms → 16.8ms**, and long frames >25ms went from 1 to 0.

That is, the scroll **position** was already correct (no rollback), and what remained was the stutter from "re-rendering every frame", which the user felt as "much improved but still a slight sticking feeling".

## Why quantizing is allowed: windowing has its own overscan margin

The only consumer of this state is `computeVisibleTrackWindow` (see `TrackList`), which renders some extra rows above and below the visible range by `overscanRows`. The `scrollTop` used for rendering is therefore allowed to **lag**: as long as the lag does not exceed the overscan budget, the window still covers the truly visible rows.

Derivation (`rh` = row height, `K` = overscanRows, threshold `step`, lag `δ`): when the window is computed with `S' = S − δ`, the lower boundary is
`floor(S'/rh) + ceil(vh/rh) + K ≥ floor(S/rh) − ceil(δ/rh) + vh/rh + K`.
To cover the truly visible last row `floor((S + vh)/rh)`, it is enough that `K ≥ ceil(δ/rh)`, i.e. **`δ ≤ K × rh`**. The upper boundary always holds (the lag only makes the window start higher; the top is never missed).

## Why half of the safe budget

The above is the **critical** condition (at `δ = K × rh` the boundary is just barely held). Taking half leaves a 2× margin, so the boundary row does not flicker into absence because of rAF timing jitter.

## Relation to other modules

- Upstream: the native `onScroll` of `TrackList` gets the new `el.scrollTop` every frame.
- Consumer: the decision result determines whether to `setListScrollTop` (which drives row windowing).
- Precedent from the same source: `TimelinePanel` once had a `commitTimelineScrollTop` using the same "rAF + step" idea, but it only served the old native scroll container of the timeline and was deleted with the "render kernel is the only path" rework (the kernel owns the scroll truth itself and no longer needs that quantization). It is kept here as a record so later people do not re-derive it.
- Independence: pure function, no DOM / React dependency, directly unit-testable.
