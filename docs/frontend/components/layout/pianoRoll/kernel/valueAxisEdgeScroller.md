# valueAxisEdgeScroller.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/valueAxisEdgeScroller.ts`

Parameter editor kernel · value-axis edge-scroll integrator.

## Contents

1. Value-axis feel constants (band width / full-band speed / soft start / **per-frame cap**);
2. `resolveValueAxisEdgeStep`: ratio + frame duration + span → Δvalue (pure function);
3. `createValueAxisEdgeScrollAxis`: wraps the value-range center as an `EdgeScrollAxis`;
4. `valueAxisScrollable`: whether the value range still has a movable centering range.

## Why the unit must be "value"

The physical scale of the value axis is the parameter value. The old implementation translated it to a 1600px `scrollTop` and back, so "how far can one frame go" had no constraint in the value domain: one stutter frame could cross 7px, and when zoomed in even 0.4 semitone. The user-reported "steps too large, can't hold the position" is exactly this.

## Feel calibration (viewport 600px, pitch span=24, 25px/semitone)

| Distance from edge           | ratio | Screen speed | Note                                |
| ---------------------------- | ----- | ------------ | ----------------------------------- |
| 20px (just entered the band) | 1.00  | 60 px/s      | full band: one screen in 10 seconds |
| 10px                         | 0.50  | 15 px/s      | middle                              |
| 4px                          | 0.20  | 2.4 px/s     | entrance of the fine-tune zone      |
| 2px                          | 0.10  | 0.6 px/s     | almost still, can stop precisely    |

The old implementation (18px / 1.6 / 0.12) gave 2.2 px/s at 2px and 28.6 px/s at 10px.

## Why the per-frame cap uses a "viewport fraction" instead of pixels

The viewport height changes and the value-range span changes; only a "fraction of the viewport" guarantees that the maximum jump at any zoom is the same visual distance.

## What it does not do

- It does not schedule frames or read the clock (`edgeScrollDriver`'s job);
- It does not convert the center into `scrollTop` (the scrollbar syncs by itself per `verticalScrollMapping`);
- It does not decide the scrollable range (the caller supplies `canScroll`).

## Symptoms of violating the boundary

If `scrollTop` is reintroduced here, the symptoms are "vertical scroll speed changes after zoom" and "the view suddenly jumps a distance while dragging" — because the `scrollTop` proxy domain and the value range are not linearly isomorphic.
