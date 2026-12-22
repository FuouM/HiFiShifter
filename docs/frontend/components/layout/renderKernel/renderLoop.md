# renderLoop.ts

Source: `frontend/src/components/layout/renderKernel/renderLoop.ts`

Timeline render kernel · render loop (dirty flag + rAF)

## Main content

Provides draw scheduling by `invalidate()` marking dirty + rAF coalescing: multiple dirty marks within one frame trigger only one `draw()`; when nothing is marked dirty no frame is scheduled (zero CPU when idle).

## Purpose

After self-drawn scrolling replaced the native scroller, rendering is no longer bound by "scroll events must be committed in the same frame" — there is no DOM content layer moving with native scrolling that needs aligning, so drawing can be left entirely to rAF scheduling. This module converges that scheduling into a single entry point: every operation that changes the picture only needs `invalidate()`, and the loop is responsible for coalescing and executing.

## The only exception: `flush()`

If a panel's input path **synchronously** writes the DOM / Canvas2D inside the event task (the parameter editor's zoom landing, value-range scrollbar, etc.), that drawing is changed to `flush()` — otherwise the same viewport would be presented by two layer systems across two frames (users reported "parameter line / original pitch line / playhead lagging by a few frames"). See the description of `flush`.

## Relationship with other modules

- Upstream: `scrollKernel.subscribe` (scroll / zoom), interaction controllers (gesture preview) and content changes (scene rebuild after a Redux commit) all call `invalidate()`; input paths that need same-task commit call `flush()`.
- Downstream: the `draw` callback is provided by the host view, and internally submits each program's drawing in layer order.
- Independence: does not depend on the DOM (rAF is injected via a parameter; tests can pass a synchronous implementation).

## Design constraints

1. **Schedule on demand**: `start()` itself neither draws nor keeps rAF resident — frames are scheduled only when marked dirty. Per-frame animation such as the playhead forms continuous drawing naturally by the caller marking dirty every frame, and the loop itself does not need to stay resident.
2. `draw()` runs **after** `dirty = false`: calling `invalidate()` again inside the callback (for example when a new change is found while drawing) correctly schedules the next frame, rather than being swallowed by this round's cleanup. `flush()` keeps the same order, so dirty marks inside a draw are likewise not swallowed.
3. `stop()` cancels the unexecuted frame and clears the dirty flag; after stopping, neither `invalidate()` nor `flush()` draws (preventing callbacks from still being held after unmount).
