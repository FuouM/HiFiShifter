# gridLineKey.ts

Source: `frontend/src/components/layout/timeline/gridLineKey.ts`

A "content key" helper for explicit grid-line arrays (used by BackgroundGrid's redraw-skip decision).

For performance, BackgroundGrid skips rebuilding the SVG path when the drawing parameters are unchanged: the path is recomputed only when the content key changes. The key must be fully sensitive to **all** grid line positions. Any single line moving must change the key, otherwise the "grid lags behind the data" misalignment appears.

## Regression guard (historical bug)

An early implementation computed a sampled checksum from `length + first 3 + last 3` lines. When dragging a **middle** change point of the Tempo Map (at a small horizontal zoom), what is affected is the whole run of grid lines anchored at that point and located in the **middle** of the array. They shift together with the label, but the total count and the first/last few lines often do not change (the first/last lines belong to the viewport edges, to other segments whose anchors are not being dragged). The sampled checksum therefore wrongly concluded "no redraw needed". As a result the grid lines refreshed with a jump only when the drag made "a line enter/leave the viewport / the count change". Visually the grid and labels were misaligned, and after release they stayed misaligned until horizontal scrolling or zooming triggered a redraw. The track view and the parameter editor share this component, so both were affected. The key must be a full-sequence key, not a sample.
