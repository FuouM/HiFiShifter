# normalizeWheel.ts

Source: `frontend/src/components/layout/timeline/kernel/input/normalizeWheel.ts`

Timeline render kernel · wheel input normalization.

## Main content

Normalizes the raw delta of a `WheelEvent` to CSS pixels:

- `deltaMode = 0` (DOM_DELTA_PIXEL) is returned as is;
- `deltaMode = 1` (DOM_DELTA_LINE) is converted by line height;
- `deltaMode = 2` (DOM_DELTA_PAGE) is converted by viewport height.

`readWheelPixels()` additionally retrieves both horizontal and vertical axes in one go.

## Purpose

Self-drawn scrolling has no browser default scrolling behavior as a fallback, so the wheel delta must be interpreted by the kernel itself. Some browsers (such as Firefox) dispatch `deltaMode = 1` events for a mouse wheel: without conversion, "one notch" would move only a few pixels on the timeline (or overshoot the other way), a huge difference from the touchpad feel. After normalization all input sources produce the same unit (CSS px), and `ScrollKernel` does not need to care about the source.

## Relation to other modules

- Upstream: the input layer (the host view's wheel listener) calls it inside the event callback.
- Downstream: the normalized result goes to `ScrollKernel.setScrollLeft` / `setScrollTop` / `setZoom` (the zoom path only needs the vertical delta multiplied by the zoom factor, likewise based on this module's output).
- Independence: pure function, with no dependency on DOM types or React. `WheelEvent` is accepted only as a minimal structural set of fields so unit tests can pass literals directly.
