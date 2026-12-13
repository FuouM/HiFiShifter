# wheelZoomIntent.ts

Source: `frontend/src/components/layout/timeline/kernel/input/wheelZoomIntent.ts`

Timeline render kernel · wheel zoom intent resolution.

## Main content

Resolves the two-axis wheel delta into a **monotonic, jitter-free** zoom in / out intent:

- `resolveWheelZoomStep()` uses "dominant axis + dead-zone accumulation" to decide whether a single event produces one zoom step;
- `WHEEL_ZOOM_DEADZONE_PX` gives the dead zone (CSS px).

## Purpose: why we cannot only look at the sign of deltaY

The old implementation was `factor = deltaY < 0 ? 1.1 : 0.9`. This rule has two defects, and both appear on Windows as **violent jitter** (measured: the row height oscillates `88 → 80 → 88 → 80` at the same position, see below):

1. **`deltaY = 0` is judged as zoom out.** `0 < 0` is false → `0.9` is taken. And `deltaY = 0` is exactly a common value for "pure horizontal gestures" (touchpad horizontal swipe) and "vertical noise returning to zero", so a horizontal gesture that should zoom is steadily judged as **zoom out**.
2. **There is no magnitude threshold at all.** Ctrl+pinch on a precision touchpad dispatches **small, frame-by-frame sign-changing** deltas (measured ±0.4 ~ ±3). Taking the sign per event ⇒ the direction flips per event ⇒ the zooms cancel back and forth, and on screen it looks like jitter rather than zoom.

The fix has two layers, and both are required:

- **Dominant axis selection**: take the larger of `|deltaX|` and `|deltaY|` to decide the direction. A pure horizontal gesture therefore zooms by the sign of the horizontal delta itself (monotonic) and is no longer hijacked by "deltaY = 0 → zoom out".
- **Dead zone + accumulation**: deltas smaller than the dead zone are accumulated and do not fire immediately; **reverse input first clears the accumulation** (a real reversal takes effect immediately). Symmetric noise therefore never accumulates to the dead zone ⇒ no zoom at all (stable), while a real wheel (±100 per notch) far exceeds the dead zone ⇒ exactly one step per notch.

## Relation to other modules

- Upstream: called every frame by the `onWheel` of `host/timelineKernelHost`, which maps the result to `WHEEL_ZOOM_IN_FACTOR` / `WHEEL_ZOOM_OUT_FACTOR`.
- Downstream: vertical zoom changes the row height (`onRowHeightChange`); horizontal zoom goes through `resolveHorizontalWheelZoom`.
- Independence: pure function + explicit state object, with no dependency on DOM / React / a real `WheelEvent`, so it can be driven directly by vitest in a node environment (the regression test for this defect relies on exactly that).

## Maintenance note

The direction convention is consistent with the old implementation: **negative delta = zoom in** (wheel up). `direction: -1` zooms in, `1` zooms out, `0` is unchanged.
