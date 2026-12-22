# pointerGesture.ts

Source: `frontend/src/components/layout/pianoRoll/gestures/pointerGesture.ts`

The **register / unregister protocol** of one pointer gesture.

## What it solves

The parameter editor has a dozen-plus gestures of the form "after pointer-down, take over the pointer until release". Each must do the same five things: install pointermove / pointerup / pointercancel on window, setPointerCapture, register the teardown with the panel (called on focus loss), undo all of the above on teardown, and **tear down only once**.

Hand-writing those five things has already caused one incident: in `710ff764`, when pointer-down was split into two modules, the freehand drawing branch was lost entirely — no pointermove, no pointerup, commitStroke never called. At that time no test drove a complete down→move→up sequence (that gap is now covered by freehandPointerDown.test.ts and gestureLifecycle.adoption.test.ts).

This module folds the five things into one call: omitting any of them is no longer possible, because callers **cannot get at** those addEventListener calls.

## Why end is idempotent

Three teardown paths race: a real pointerup, pointercancel, and each gesture's own "key already released / tool switched / focus lost" branch. All call end; running it twice would run the commit twice (e.g. committing the same stroke twice). So the active flag is set on **entry**, and later callers return immediately.

## Why the registration function itself is passed to the panel

`setActivePointerGestureEnd` / `clearActivePointerGestureEnd` pair by **function identity** (see usePianoRollInteractions: when identity does not match, nothing is cleared, so a later gesture cannot erase the earlier one's registration). Hence a single endFromFocus is fixed here, and registration and unregistration use the same reference.
