# edgeScrollDriver.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/edgeScrollDriver.ts`

Parameter editor kernel · drag edge auto-scroll driver.

## Contents

1. Clock: this frame's duration is measured from the **previous frame**, and is reset when the pointer leaves the trigger band;
2. rAF loop: keeps scrolling while the pointer rests at the edge; stops on leaving the band / reaching a boundary / release;
3. Dispatch: hands "pointer position + bounds + frame duration" to each axis's `apply`.

## Optional per-frame axis gate

`resolveAxes` (optional) returns which axes are allowed this frame; `{x:false,y:false}` skips even reading axis scrollability. It is the structural expression of "this gesture has no vertical axis", not a speed turned down to 0.

## What it does not do

- It does not know units (px or parameter value) — that is `EdgeScrollAxis`'s business;
- It does not know tools or parameter blocks, and does not write React state;
- It does not compute speed, band width or soft start itself (that is `edgeScrollAxis` / `valueAxisEdgeScroller`'s business).

## Why the clock must be "since the previous frame" rather than "since the previous step"

The old implementation advanced the clock inside `step()`. When the pointer left the trigger band the driver **did not schedule a frame**, so `lastStepAtMs` stayed at the moment of the last real scroll; the first frame after the pointer re-entered the band got the "idle time outside the band" (at most 200ms, truncated by `GESTURE_GAP_RESET_MS`) and made up a large distance in one go. The "one jump per brush" users saw when rubbing back and forth along the edge was exactly this. The rule now is:

- the clock only advances inside the band;
- leaving the band ⇒ `lastFrameAtMs = null`;
- the first frame after reset has `frameMs = 0` (displacement is always 0), and only the second frame has the real frame duration.

The cost is starting one frame later (about 16ms) on each band entry, in exchange for a **continuous** speed curve.

## Why frame duration is computed once per frame

`frameMsFor` advances `lastFrameAtMs`. If each axis called it once, the second axis would always get 0 — the symptom is "only horizontal scrolls, vertical never moves however you drag", or vice versa (depending on axis order).

## Why `ticking` is needed besides the clock: the two duties of the frame token

`rafId` expresses two things at once: "a frame has been scheduled" and "this frame is executing". The old implementation cleared it on **entry** to `tick()`, which only served the former; so any re-entrant `track()` from inside `apply()` misread "executing" as "idle" and scheduled a frame, while the end of `tick()` scheduled another — each frame **net-added one orphan callback nobody cancels**, with no upper bound.

In production code this re-entry **always happens**: the value axis's `apply` → commit the value-range viewport → publish the interaction viewport → a subscriber synthesizes `pointermove` → the gesture's `onMove` → `track()` of the same driver. (Task 1 also changed that broadcast to microtask-coalesced, see `pianoRollGestureViewportBus`; but the driver itself must stand on its own — any axis and any caller may re-enter.)

Symptom: the longer you drag, the slower it gets. Frame N runs `tick()` N times, each with at least two `getBounds()` calls (= `getBoundingClientRect()`, forcing synchronous layout) ⇒ O(N²).

The rules now (**invariants**; read these three before changing code):

- **I-1** `rafId !== null` ⟺ **exactly one** pending frame; during execution (`ticking`) no new frame-scheduling request is accepted, and the only scheduling entry is `schedule()`.
- **I-2** `getBounds()` is taken once per frame; both axes and the in-band test share the same rectangle.
- **I-3** `stop()` increments the cancel generation; if the generation changed when `tick()` finishes, it does not continue the frame chain — so a `stop()` from inside `apply()` also leaves no frame behind.

## Symptoms of violating the boundary

- Clock measured per step: the view jumps in steps when rubbing the edge;
- Frame duration computed once per axis: only one axis takes effect;
- Still scheduling frames after reaching a boundary: CPU spins idle until release, with a dirty redraw each frame;
- Clearing `rafId` on `tick()` entry without setting `ticking`: the longer you drag, the slower it gets (see above).
