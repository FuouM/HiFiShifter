# touchGesture.ts

Source: `frontend/src/components/layout/gestures/touchGesture.ts`

Touch gestures: one-finger pan + two-finger pinch zoom + inertia.

## Why not the common pinch implementation (and not copying the usual way)

The common pinch implementation is a **ratio law**: `factor = spreadNow / spreadBefore`. When the two fingers are nearly parallel (spread close to 0) it **explodes** — the denominator tends to zero, the zoom changes by tens of times within one frame, and the view jumps to an impossible position. And "two fingers coming together" is exactly the most common ending posture of a zoom-out gesture.

Here an **absolute zoom law** is used: `factor = e^(k · Δspread)`. It depends only on "how many pixels the distance between the two fingers changed in this frame", independent of the current distance:

- it never explodes (`e^0 = 1`; if Δ is bounded, factor is bounded);
- the zoom rate is proportional to gesture speed, and the feel matches the **physical distance** of finger movement;
- when the two fingers slowly approach, it is a smooth exponential decay and does not stop suddenly.

## Why "same-frame commit" is mandatory

The zoom semantics is "the anchor pixel stays still": `scrollLeft' = anchorSec · pxPerSec' - anchorX`. If `pxPerSec` and `scrollLeft` were committed in two steps (for example one via dispatch and one via a ref), the viewport of the frame in between would be inconsistent — the view would zoom first and then jump back, and the user sees **oscillation**. So this module only produces "factor and anchor given together in one call", and the caller commits both in the same `setViewport`.

## Why a 2→1 finger cooldown is needed

At the end of a two-finger pinch, usually **one finger is lifted first**. The remaining finger's position differs from the pinch center; if it immediately turned into a pan, the view would "jump once" and then follow the finger — the user thinks the gesture went out of control. A 150 ms cooldown makes that lift completely ignored, and pan is entered only when the user moves **again**.

## Design constraints

Pure state machine + pure functions, no DOM / React, fully unit-testable in a node environment.
