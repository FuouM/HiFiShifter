# useViewportGestures.ts

Source: `frontend/src/features/touch/useViewportGestures.ts`

Viewport gestures: connects the recognizer of `gestures/touchGesture.ts` to the canvas viewport.

## Why reuse the recognizer and not rewrite it

That 287-line implementation already gets three easy-to-get-wrong things right: an absolute zoom law (no explosion when two fingers are parallel), a 2→1 finger cooldown (lifting one finger does not make the picture jump), and exponential inertia. It was previously **dead code** (referenced only by its own unit test) — this module is its first real consumer.

## Why pinch goes through a "synthetic ctrl+wheel" and not directly changing zoom

Both canvases already have a mature wheel-zoom channel (anchor conversion, bound clamping, synchronization with the other panel, same-frame commit). Pinch and ctrl+wheel are the same thing semantically (browsers map it the same way: trackpad pinch = ctrl+wheel), and `pinchDeltaFromWheel` / `accumulatePinchSteps` are already written in the repo on this equivalence. Synthesizing an event and handing it to the existing channel gets, for free, the two already-tuned behaviors "anchor does not drift" and "two panels stay in sync"; writing the zoom math again would open a second source of truth for the same semantics.

## Why intercept in the capture phase

The kernel host and the canvas edit gestures are all attached in the bubble phase. Once panning is established, the edit gesture must **not see** this press at all — otherwise "dragging a Clip while scrolling" occurs. `stopPropagation` in the capture phase is the only moment that can guarantee it.

## Why desktop must stay byte-for-byte unchanged

The listeners are installed on desktop too (touchscreen laptops emit `pointerType === "touch"`). When `enabled` is false this module registers no listener, so the desktop path has no change at all.
