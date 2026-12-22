# edgeAutoScroll.ts

Source: `frontend/src/components/layout/shared/edgeAutoScroll.ts`

Drag edge auto-scroll · geometry (pure functions, shared across kernels).

## Main contents

1. `resolveEdgeScrollRatio()`: pointer position + viewport bounds → normalized in-band ratio. This is the **only** copy of edge geometry in the repo; the consumer multiplies in its own units (pixels or parameter values);
2. `resolveAxisEdgeScrollDeltaPx()` / `resolveEdgeScrollDeltaPx()`: ratio × speed × frame duration → this frame's pixel step (the timeline's direct consumer entry);
3. `edgeScrollMaxLeftPx()`: the rightmost position the viewport can scroll to (the upper bound of `scrollLeft`);
4. Two speed-independent constants: edge band width and ratio cap.

## Why a separate module

The timeline kernel (`timeline/kernel/input/dragAutoScroll.ts`) and the parameter-editor kernel (the callers of `pianoRoll/kernel/dragArithmetic.ts`) both need this geometry, and each side used to write its own **implementation**. Two implementations mean tuning the feel requires editing two places, and missing one shows up as "the two panels scroll differently" — there is no reason for the same formula to exist in two copies.

This module depends only on arithmetic, not on DOM / React / either kernel, so both sides can depend on it directly without coupling the kernels to each other.

## Why speed is a parameter and not a constant

The **maximum speeds** of the two panels are intentionally different: the timeline uses 720 px/s (clips are wider, and in overview one clip may span half the viewport; scrolling too fast makes precise dropping difficult), the parameter editor uses 1080 px/s (= its original "18px per frame" @60Hz; curve editing needs to cross the project faster). What is shared is the **formula**; the feel parameters belong to each side — unifying the speed to one value would change the existing feel of one panel, which is not the purpose of this fix.

## Why "speed per second" and not "step per frame"

Per-frame steps would make the scroll speed vary with the refresh rate (or event frequency): 60Hz vs 120Hz differ by a factor of two; and the old implementation of "scroll N pixels per pointermove event" was worse — a mouse with a 1000Hz polling rate scales 18px/event to 18000 px/s, so the same gesture differs by an order of magnitude in speed across mice. Here it is expressed in px/s and multiplied by this frame's actual duration, so the speed is decoupled from both frame rate and event frequency.

## Maintenance notes

To tune the feel, **only change the speed constants passed by callers**, do not change the formula structure — three properties are pinned by unit tests: linear acceleration inside the band, a ratio cap of 1.5, and "step proportional to frame duration".
