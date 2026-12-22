# dragAnchor.ts

Source: `frontend/src/components/layout/timeline/runtime/dragAnchor.ts`

Drag anchor conversion: converts "viewport + pointer screen position" into **time** and keeps the grab offset constant.

## Problem to solve (1)

A drag's drop point = object base + pointer displacement. The displacement used to be computed as `(current content pixels − content pixels at press) / current zoom`. The problem is that **content pixels = seconds × zoom**; once the zoom changes, the content pixels at the same screen position change. During wheel zoom, "the content pixels at press" is a reading on the old ruler, and dividing it by the new zoom shifts the resulting seconds as a whole by about `pointer seconds × (1 − p₀/p₁)` (zoomed to 2x with the pointer at 60 s ≈ 30 s off). Users reported it as "scrolling/zooming during a drag causes severe offset".

## Solution (1)

Convert both the start and the current point to **time** and then subtract (`dragDeltaSec`): time does not change with zoom, and scrolling is counted by both sides and cancels.

## Problem to solve (2)

But the "grab offset" is then also frozen as **time**. If the user grabbed the object at a **nonzero offset** (grabbing the middle of a clip; grabbing the Tempo change-point flag: the flag's left edge is aligned to the change point and the label is tens of pixels to its right), the **pixels** that time represents at the current zoom scale with the zoom: zooming 2x turns a 40px grab offset into 80px, and the object gets farther and farther from the cursor (user report: "when zooming horizontally this rightward offset gets bigger and bigger").

## Solution (2)

`anchoredDeltaSec`: the grab offset is held constant in **screen pixels**. At press, record the pixel distance "pointer − anchor", and each time afterwards convert it back to time with the **current** zoom. Then "wherever you grabbed it, it stays" holds in the **pixel** sense (the same as dragging a window title bar, which is the user's expectation of dragging).

It is a pure function with no React dependency. See the same-named test (it iterates over many zoom/scroll combinations to pin the "no offset" contract).
