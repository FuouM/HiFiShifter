# paramBlockPreviewRelease.ts

Source: `frontend/src/components/layout/pianoRoll/paramBlockPreviewRelease.ts`

The **only** release criterion for parameter-block previews.

## What problem it solves

The old implementation judged a preview could be removed by "whether the locally derived geometry already equals the preview geometry". That condition holds **one render** after pointerup (`setParamBlockState` commits synchronously), so: the preview is removed → the curve returns to the old value → the block is resampled from the old curve → the user sees "first bounces back to the old parameter"; only when the authoritative window arrives does it jump to the new value — i.e. "then takes effect as the new parameter". The transition handle is worse: its geometry does not change at all, so the same render already satisfies the criterion.

## The current criterion

Only one: **the authority produced by this commit is already visible.**

- A commit with curve patches: curve revision advanced ∧ authority watermark confirmed ∧ the current window contains the committed segment — all three must hold at once (missing one means what we see is still the old curve);
- A pure layout commit: it suffices that the geometry contains the new value (there is no curve to bounce back).

## Timeout

A timeout does not mean "no need to wait any more" but "read the authority back first, then remove": the caller must first `flushReadback()` + `clearLiveEditOverride()`, otherwise the first frame after removing the preview is still the old curve — exactly the phenomenon this module is meant to eliminate.

## Boundary

Pure function: reads no React, sends no requests, changes no ref.
