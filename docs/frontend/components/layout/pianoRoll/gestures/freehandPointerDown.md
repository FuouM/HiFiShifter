# freehandPointerDown.ts

Source: `frontend/src/components/layout/pianoRoll/gestures/freehandPointerDown.ts`

Pointer-down for freehand drawing (including right-click / pen-barrel erase).

## Why a separate file

It was originally the **else branch** (263 lines) of `if (usesVibratoPath) … else …` in `canvasPointerDown.ts`. When the previous round split pointer-down into a "selection branch / vibrato branch" pair of modules, this branch was not moved along but **vanished entirely**, so freehand drawing was left with only the initial stroke contact: no `pointermove`, no `pointerup`, `commitStroke` never called. The user saw "press and drag only takes effect at the moment of pressing". This file moves it back as it was.

## Relationship to the vibrato branch

The two are mutually exclusive: `usesVibratoPath` (line / vibrato tools) goes to `vibratoPointerDown`, everything else (freehand / erase) goes here. The branch decision stays in the caller; this file only handles "how the stroke proceeds after pointer-down".

## Why edge scrolling goes through `onEdgeScrolledRef`

The driver is constructed in `canvasPointerDown` and its closure reads that slot. Passing it by value would yield a copy, and writes to it would not reach the driver's closure. Same convention as the vibrato branch.
