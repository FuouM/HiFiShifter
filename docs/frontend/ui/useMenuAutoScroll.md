# useMenuAutoScroll.ts

Source: `frontend/src/ui/useMenuAutoScroll.ts`

The auto-scroll engine of menu hint rows (hover slow scroll / click to page / long-press fast scroll).

## Why the three gestures share one rAF loop

The three inputs produce **the same result**: push `scrollTop` a distance in some direction. Splitting them into three sets of timers would give three answers to "when to stop" — and "stop" is exactly where mistakes are easiest (reaching the boundary, finger lift, pointer leave, wheel intervention, unmount, window blur). Here there is only one `Motion` description + one loop, and the stop conditions are written once.

## Why "pixel accumulation" and not "round per frame"

220 px/s at 60fps is 3.67px per frame. Rounding directly would make the actual speed 3px/frame (180 px/s, 18% slower), and at slow scrolling (30 px/s) it would **not move for a single frame**. After accumulating the remainder, speed is decoupled from frame rate.

## Why "while pressed" is recorded separately

A hint row is hidden when scrolled to the end (`data-visible` is cleared → `pointer-events: none`). If the finger is still pressed, the element becoming un-hittable makes `pointerup` land elsewhere — so "hold to fast-scroll to the bottom" would leave a pressed state that never receives its release. So visibility is frozen while pressed and written once more after release.
