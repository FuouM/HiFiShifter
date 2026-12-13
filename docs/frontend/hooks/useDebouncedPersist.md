# useDebouncedPersist.ts

Source: `frontend/src/hooks/useDebouncedPersist.ts`

Debounced persistence hook: delays writing a frequently changing value to `localStorage`.

## Main contents

After the value changes, it is written after `delayMs`; if the value changes again meanwhile the timer resets, and only one write happens after changes stop. On unmount, a value not yet written is written immediately.

## Purpose

`localStorage.setItem` is **synchronous** disk-backed I/O. Placing it in an effect that depends on `pxPerSec` / `rowHeight` would trigger one synchronous disk write on **every frame** of wheel zooming, competing with the same frame's React render and canvas redraw, showing up as obvious stutter. With debouncing, a continuous zoom gesture writes only once.

## Relation to other modules

- User: `components/layout/TimelinePanel` (persists `pxPerSec` / `rowHeight`). It once became dead code when the old timeline scroll container was deleted; after the kernel-ization, TimelinePanel resumed using it — the read side (`useTimelineState` reads these two keys at initialization) is semantically unchanged: debouncing only postpones the write timing and does not change key names or values.
