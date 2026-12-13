# playheadInvalidation.ts

Source: `frontend/src/components/layout/timeline/kernel/scene/playheadInvalidation.ts`

Timeline render kernel · playhead value resolution and dirty-marking decision (pure functions).

## Main content

1. `resolvePlayheadSec`: takes the value between two sources, the "live getter" and the "data mirror";
2. `shouldRepaintForPlayhead`: decides whether the current playhead position, relative to the last painting, is worth a repaint.

## Purpose: what it fixes

The kernel's render loop is **purely dirty-flag driven** (`renderKernel/renderLoop`: `start()` does not draw, and there is no resident rAF). The ground truth of the playhead position is held by the panel's visually interpolated ref and passed into the kernel through the data mirror, and **a mirror change does not automatically mark dirty**. So after clicking the ruler to seek: the ruler playhead (declaratively rendered by React) moves, but the kernel's self-drawn track-area playhead is never repainted and freezes at the old position.

Dirty marking alone is not enough: the data mirror is written during the **panel render phase**, while the visual interpolation ref is updated in an effect, so the mirror **lags one commit behind**. Positioning the playhead with the lagging value would leave it at the previous frame's position, so the value must also be taken through the live getter. One function solves "get the true value", the other solves "repaint when it changes"; neither can be missing (which is why they are in the same module).

## Relation to other modules

- Upstream: the frame commit of `timelineKernelHost` (`syncDom` / `draw`) and the wheel zoom anchor.
- Independence: pure functions, no DOM / WebGL / React dependency, unit-testable in a node environment.

## Design constraints

1. The tolerance is an **absolute value** rather than strict equality: the playhead position comes from `performance.now()` extrapolation, and the same logical position has tiny floating-point jitter between two reads. Strict equality would judge "changed" every frame and turn the idle state into continuous repainting.
2. A last value of `NaN` is treated as "not painted yet" and must return true (the first frame cannot be skipped).
3. A non-finite current value returns false: better to stay still than write NaN into `style.transform` (NaN invalidates the whole layer of that element, and no error is reported).
