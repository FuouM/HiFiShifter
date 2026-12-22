# paramBlockGeometryFreeze.ts

Source: `frontend/src/components/layout/pianoRoll/paramBlockGeometryFreeze.ts`

Source of block geometry during gestures.

## Problem

A parameter block is a **segment** of a parameter line: its geometry is derived from `(clips, editSet, framePeriodMs)`, and during timeline gestures `clips` receives only a **Redux optimistic update** (the backend gets the commit only on release). The parameter line is the opposite: it comes from the backend `get_param_frames` and is refetched only after `paramsEpoch` increments (= persisted).

So throughout the gesture "the block follows the Clip Take while the parameter line stays in place" — the block slides off the curve it annotates. Slip / move / stretch all do this, more obviously the longer you drag.

## This module's responsibility (one thing only)

Decide which clip geometry the block layer uses this frame: **during a gesture use the snapshot from the gesture start, at other times use live values.**

Why not "make the parameter line follow too": that would need recomputing the whole curve on the frontend (source-domain affine + Loop wrap-around + energy-domain fusion), i.e. writing the backend's assembly logic a second time — the loudness one (`loudnessGeometryWarp`) has already shown the cost, and it only acts on the waveform's amplitude multiplier, not on the parameter line itself. Freezing the block layer is the zero-math equivalent solution, and agrees with the criterion the user gave: "do not render parameter block changes during dragging, render them correctly after release".

## Why the snapshot must be the "gesture start"

The interaction lock (`_interactionLockCount`) is +1 only at the **first real displacement frame**, while the optimistic write has already been dispatched in that same frame (React coalesces into one render). So in "the frame that sees `lock > 0`", `s.clips` already carries the first frame's displacement, and reading it would miss that frame. The snapshot is built by `clipGeometryPreviewBus` before any optimistic write (the publisher is `beginKernelGestureInteraction`).

## Boundary

- Only the **block layer** is frozen. Automatic syllable analysis, waveform and timeline all use live clips — they describe the material itself, unrelated to block segmentation.
- The parameter block's own gestures (drag / stretch / transition) do not pass through here: they change `editSet`, and the geometry input is unchanged.
- After release the publisher clears the snapshot, and the block layer catches up with the authoritative geometry at the **next render**; this frame is synchronized with the Clip layer refresh, so there are no two jumps of "first the optimistic position, then the authoritative position".
