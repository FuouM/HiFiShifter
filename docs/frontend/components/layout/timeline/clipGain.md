# clipGain.ts

Source: `frontend/src/components/layout/timeline/clipGain.ts`

The clip's **item-level** gain: the layer that the timeline knob edits and the header label displays.

## Why a function

REAPER's item gain and take gain are two separate knobs. If rendering, geometry and labels each decide which layer to read, one of them will eventually read the wrong one (the symptom is "the label shows 0 dB, but the sound is −6 dB"). Reading it from here gives a single answer to which layer is read.

## Where it is used

At every construction point that projects a `ClipInfo` into a "view clip" (hit block, render block, lane block): write the item gain into the view's `gain` field. Downstream style resolution and labels are then automatically consistent, with no need to add a new field to each of the four view types.

A missing `clip_gain` (old payloads) is treated as 1.0. 0 is a legal mute value and must not be treated as "missing".
