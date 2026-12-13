# notebookFontZoom.ts

Source: `frontend/src/components/layout/notebook/notebookFontZoom.ts`

Wheel zoom of the notebook editing area's font size (Ctrl/⌘ + wheel).

## Why it is a separate file

The only thing the wheel gesture has to decide is "what does this step turn the font size into", and it has three boundary cases (up to the top, down to the bottom, this event produces no zoom step), each corresponding to one decision of "whether to write the setting + whether to persist it". Pulling it out of the panel component lets these boundaries be tested directly — the panel needs TipTap mounted to render, and boundary cases are almost never covered by that kind of test.

## Why the kernel's wheel decision is reused

"Ctrl+wheel = zoom" already has an implementation in this repo (canvas zoom of the timeline / piano roll), and the two pitfalls it hit are exactly the same here:

- `deltaY < 0 ? zoom in : zoom out` judges `deltaY === 0` (a pure horizontal gesture, vertical noise reduced to zero) as zoom out;
- without an amplitude threshold, small sign-flipping increments from a precision touchpad make the direction flip event by event, showing up as "violent jitter" rather than zooming.

So **no decision is invented here**: the direction is given by the kernel's `resolveWheelZoomStep` (main axis + dead-zone accumulation), and this module only converts its direction into a font size, advancing one step in the `pixels` unit of `stepPolicy` (the same step semantics as the input box and arrow keys in the settings dialog).
