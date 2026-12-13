# pinchGesture.ts

Source: `frontend/src/utils/pinchGesture.ts`

Recognition and accumulation of touchpad pinch gestures (pure functions, unit-testable).

## What it solves

The **only** way the web platform reports a touchpad pinch is `ctrlKey` (`metaKey` on macOS) + `wheel`. This project previously called `preventDefault()` unconditionally on such events in `App.tsx` (to disable the WebView's page zoom), so **the gesture was silently dropped**: touchpad users had neither browser zoom nor in-app zoom, and pinching did nothing at all.

The correct approach is to keep blocking page zoom but to **recognise the same batch of events as a zoom gesture** and dispatch it to the current surface.

## Why `ctrlKey` alone cannot be the criterion

A real mouse with Ctrl held while scrolling the wheel also carries `ctrlKey`. At the web layer the two **cannot be told apart** (`WheelEvent` carries no `pointerType`), so no distinction is made here — instead "pinch = zoom" is made to hold for both: Ctrl+wheel should be zoom anyway.

## Units and anchor

Internally the unit is the "notch": `PINCH_UNITS_PER_NOTCH = 100` has the same origin as the existing wheel path's `Math.max(1, Math.round(|delta| / 100))`; the per-notch ratio factor `PINCH_FACTOR_PER_NOTCH = 1.1` matches the existing `0.9 / 1.1` of `PianoRollPanel`. So continuous pinching **exactly reproduces** the existing feel at the granularity of "one notch", only without the steps.

## Design constraint

Pure functions + constants, touching neither DOM nor React (except the bus — which only does subscription forwarding), fully unit-testable in the node environment.
