# useRepeatPress.ts

Source: `frontend/src/ui/useRepeatPress.ts`

Press-and-hold repeat triggering.

## Purpose

For **accumulative** actions such as "smooth": click once to take a step, hold to keep going — the same feel as keyboard auto-repeat (wait a short delay first, then repeat at a fixed interval). It is a hook rather than being written into one button because any "click once, one step" action needs it, and each caller wiring its own timer would inevitably drift (delay, interval, who is responsible for cleanup).

## Why pointer and keyboard take two paths

A pointer press must respond **immediately** ("a short press executes once at once"), while a `<button>`'s `click` only arrives at release — wiring both would trigger once more. Here `event.detail` tells them apart: a pointer click has `detail >= 1` (already triggered on pointerdown, skip), and keyboard activation (Enter / Space) has `detail === 0` (supplied here). No "has it been pressed" boolean flag is used, so there is no corner case of "after pressing, no click arrived, the flag is stuck and swallows the next keyboard operation".

## Why the pointer must be captured

If, after pressing, the pointer is dragged out of the button and released, without capture `pointerup` is not received and repeating would run forever. Capture guarantees that `pointerup` returns to the button.

## Callers must add `hs-touch-none` to the element

Hold-repeat presupposes "the pointer never left the element". On touch devices, slight finger drift is interpreted by the browser as scrolling and dispatches `pointercancel`, interrupting repeating — and `touch-action` must be set **before** the touch begins; this hook cannot remedy it afterwards (pointer capture also cannot stop the browser taking over the gesture). See `index.css` for the class definition.
