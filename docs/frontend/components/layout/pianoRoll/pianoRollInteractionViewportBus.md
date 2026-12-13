# pianoRollInteractionViewportBus.ts

Source: `frontend/src/components/layout/pianoRoll/pianoRollInteractionViewportBus.ts`

The parameter editor's "interaction viewport" bus.

It is kept separate from `pianoRollViewportBus`, which serves only sticky layers: interaction replay needs to know both the horizontal projection and the vertical value range (center / span / height). During a drag, a change in any field must replay one pointermove at the latest pointer position, otherwise blocks/selection stay at old content coordinates.

## What it does not do

It does not judge "whether to replay" (that is the pure function of `viewportReplay`), reads no React state, and schedules no frames.

## Why publishing is a **microtask** rather than synchronous

The value axis's `apply()` calls publish inside a scroll frame, and the subscriber (`viewportReplay`) **synchronously** synthesizes a `pointermove`. The gesture's `onMove` receiving it re-enters `edgeScrollDriver.track()` — exactly the fuse of "one extra rAF scheduled per frame" (see the `ticking` explanation in `kernel/edgeScrollDriver`). With a microtask, re-entry happens after this frame's tick returns, when the frame token is back in place; also, multiple publishes in the same frame are coalesced into one.

## Why get() is still synchronous

A new subscriber must be able to get the current value at once. Only the **notification** is deferred; the state itself is not.

## Symptoms of violating the boundary

- Publishing changed back to synchronous: the longer you drag the slower it gets (one extra rAF per frame, see the driver module header);
- Removing "no broadcast when the value is unchanged": three commits in the same frame each trigger one replay, and sampling runs three times;
- Making `get()` asynchronous too: reads EMPTY at the moment of mounting, and the block being dragged flickers.
