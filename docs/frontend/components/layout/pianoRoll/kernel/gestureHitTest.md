# gestureHitTest.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/gestureHitTest.ts`

Parameter editor kernel · gesture hit testing (pure functions)

## Contents

Extracts "which interactive target is the pointer on" in the parameter editor into pure functions: curve neighborhood, selection left/right edges, selection body. The decision depends only on the pointer position and **serialized geometry inputs** (value→y projection, selection boundary pixel coordinates, curve sample arrays); it does not touch DOM / React.

## Purpose

The parameter editor interaction in this project was previously concentrated in a hook of nearly four thousand lines (`usePianoRollInteractions`), with hit testing mixed into the gesture state machine: it could neither be unit-tested nor reused during migration. Following the existing practice of `timeline/kernel/interaction/`, it is extracted as a pure module; each decision has unit tests, and the hook only "fetches geometry → asks for the hit → dispatches the gesture".

## Relationship to other modules

- Upstream: called by `usePianoRollInteractions` on pointerdown / pointermove.
- Downstream: the gesture state machine enters the "drag selection / stretch edge / drag curve / draw line" branches according to the hit result.
- Independence: pure functions, no dependency on DOM / WebGL / React; fully unit-testable in a node environment.

## Design constraints

1. **Hit radius and projection must share a source.** The curve neighborhood test converts value to y with `valueToY` and then compares distances; it must not use "value difference × some factor", which diverges from the visible curve after zooming / switching parameters.
2. **The +0.5 offset for pitch must be applied.** When `render.ts` draws a pitch curve it adds 0.5 to the MIDI value so the curve sits at the key center (same source as `curvePoints`); if the hit test omits it, the pointer would have to deviate half a key height from the curve to hit. This offset was inconsistent several times in the project, hence it is explicitly centralized here.
3. **Non-finite input is always a miss.** `Math.abs(NaN - x) <= w` is always `false`, which looks like the safe side already, but relying on that implicit behavior makes "why did it not hit" hard to debug; explicit rejection is more reliable.
