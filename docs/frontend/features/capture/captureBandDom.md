# captureBandDom.ts

Source: `frontend/src/features/capture/captureBandDom.ts`

Writes the **live capture bands** into the DOM, once per kernel frame. Used by the timeline
(`timeline/kernel/host/captureRangeLayer.ts`) and by the parameter editor ruler
(`pianoRoll/kernel/host/pianoRollHostDomSync.ts`).

## Why the bands exist

During capture something on screen must be moving. Without them the user sees a "0.0 seconds captured"
number and a static timeline.

## Why several bands

While capturing, the user can jump the cursor and keep recording. A union of 0..3 s and 30..33 s would
draw 27 s that were never recorded. The backend sends the covered ranges and each gets its own element.

## Why the kernels write them

The geometry used to exist twice (React plus rAF in the timeline, kernel code in the parameter editor),
and one side always lagged. Now both kernels write from the viewport of the frame they draw, so bands,
ruler and playhead cannot drift apart.

## The pool needs its own container

`syncCaptureBandElements` adds and removes children of the container it is given. Pass an element that
React does not fill; otherwise the pool removes nodes React still owns.

## Why edges are snapped to device pixels

At dpr 1.25 or 1.5 an edge on half a physical pixel is anti-aliased and seems to change width.
