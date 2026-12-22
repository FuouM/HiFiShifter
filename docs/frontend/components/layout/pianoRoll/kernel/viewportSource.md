# viewportSource.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/viewportSource.ts`

Parameter editor · viewport source for panel-side render projection.

## Contents

Decides which `{pxPerSec, scrollLeft}` the panel's own drawing (Canvas2D detail layer, **visible-segment selection** of the curve layer, waveform broadcast, ruler playhead) uses.

## Why the panel's refs cannot be used directly (the root cause of a real defect)

The panel's `pxPerSecRef` / `scrollLeftRef` are synchronized to the new React state values already during **render** (so that other emits read the latest value). But React allows "rendered but not yet committed" (concurrent rendering can be interrupted and discarded by a higher-priority update); at that moment the kernel still holds the old value and the DOM still holds the old value — only the refs have changed early. So any drawing gets a "mixed viewport" pair: the panel's Canvas2D / curve visible segment draw by the new viewport, while the host GL (grid / keyboard / curves / playhead) and DOM (ruler translation / grid layer) draw by the kernel's old viewport. The manifestation is "these lines are offset".

The timeline side solved this long ago with the same idea (`useTimelineState.livePxPerSec`: per-frame publishing always takes the **kernel truth**, not the render-time ref). This function brings that convention to the parameter editor: whenever the host exists, render projection always follows the kernel viewport; only when the host has not been created yet (mount time) does it fall back to the refs.

## The same convention must also cover the **interaction** path (the root cause of a real defect)

This function was previously used only by the render path, while the **pointer → beat** conversion (box-select start/end, selection edge hit testing, ruler seek) still built its own axis in the interaction hook, reading `scrollLeftRef` directly. Since `scrollLeftRef` is written back during render from React state quantized to 256px, after scrolling it can lag the kernel by up to 255px, so: the selection block on screen is drawn by the kernel while the box-select conversion is computed by the lagging ref — the landing point of the region the user outlined differs from the area the mouse swept by that same distance ("selection offset"). The interaction side now uses the same kernel truth (`getViewportTruth` in `usePianoRollInteractions`), so this file has become the **common** viewport source contract for both kinds of paths.

Special note: the kernel viewport is exposed as **draw coordinates** (native value minus the sync offset), consistent with the panel layers' convention, so no further conversion is needed here.
