# clipHeaderControls.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/clipHeaderControls.ts`

Timeline render kernel · clip header control hit testing.

## Main content

Maps "local coordinates inside the clip header" to a concrete control (mute / link / formant / gain knob / gain label / rate label / name area).

## Purpose

In kernel mode clips are **self-drawn** (GL block faces + Canvas2D detail layer), and the header controls have no DOM to click. This module makes "**what you see = what you can click**" hold: it **directly consumes the return value of `buildTimelineClipVisualStyle`** (the drawing side uses the same function), instead of copying a second set of offsets. Two copies of position constants will drift sooner or later, and the drift shows up as "clicks are inaccurate", a very hard-to-attribute problem.

## Relation to other modules

- Upstream: the host calls it after `hitTest` has judged the `header` zone (see `host/timelineKernelHost`).
- Dependency: `ClipHeaderControlStyle` is a **structural subset** of the return value of `buildTimelineClipVisualStyle` (it declares only the fields this module uses), so no runtime value needs to be imported, and this module stays a pure function that is directly unit-testable.
- Independence: no DOM / React dependency.

## Coordinate system

`localX` has the **clip left edge** as origin and `localY` has the **clip top edge** as origin: the same coordinate system as the offset constants of `buildTimelineClipVisualStyle` (in the renderer it is `clipLeft + style.xxxOffsetX`).

## Decision priority

Vertical out of range → left badges (rectangles) → gain knob (circle) → rate label → gain label → name area.

Two deliberate ordering decisions:

1. **Badges before the knob**: the knob's circular test has a tolerance, so testing the knob first would eat the left edge of the adjacent link badge.
2. **Rate before gain**: the two labels are adjacent and rate is to the left of gain; testing gain first would swallow the left half of the rate label.
