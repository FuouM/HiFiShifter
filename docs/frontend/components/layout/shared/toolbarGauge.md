# toolbarGauge.ts

Source: `frontend/src/components/layout/shared/toolbarGauge.ts`

The toolbar's "does it fit" criterion: try every tier on the **real row**, inside one synchronous task.

Both editors (parameter / MIDI) share the same gauge; see the `toolbarOverflow` module notes.

## Why it is needed

The old implementation tied "measuring" and "presenting" to the same state: whenever content changed it **reset the tier to 0** and then relied on frame-by-frame convergence (hiding only one tier each time). What the user saw was "first stretched to the full length, then retracted tier by tier" — up to 9 frames, about 150ms of visible jerk, during which yielded pills would light up again (the secondary parameter curve flashed along).

## Why "invisible clones" are no longer used

The previous version cloned the row off-viewport, stretched it to `max-content` and read `scrollWidth` as "how wide this tier needs". Both were wrong, differing by ~100px in measurement:

1. `max-content` gives 0 for `flex: 1 1 0` children (the smoothness slider) and `full-width` dropdowns, so the criterion always felt "still fits";
2. The clone's layout is not equivalent to the real row (measured: the left / right cluster allocation differs by 10px at the same width), so what was measured was the answer of "another page".

Now the real row is measured directly: **all tiers are tried in the same synchronous task**. The browser paints only at the end of the task, so intermediate states never appear on screen — exactly the property the original design wanted, and no clone is needed.

## Three constraints that must be kept

1. **There can be only one copy of the criterion**: the show/hide rule comes from `toolbarOverflow.slotDisplay`, the same function as the render-side `ToolbarSlot`. Writing one each will sooner or later diverge, and the divergence shows up as "what was measured is not the page the user sees".
2. **The budget must be fixed**: the available width is taken once at the start of measurement and the same number is used throughout. If `row.clientWidth` were re-read mid-measurement, one table would span several widths and match no frame.
3. **Content must not depend on the tier**: see the iron rule in the `toolbarOverflow` module header. Measurement is only responsible for "trying show/hide"; once a tier changes content (e.g. removes a control from the DOM), the criterion becomes self-feedback and starts to oscillate.

## The criterion: overflow, not "content width"

With the available width in place, ask: **does it overflow?** Look at two places:

1. The row itself `scrollWidth > available width` — the right cluster (`min-width: auto`) does not fit;
2. **Any direct child** `scrollWidth > clientWidth` — the left cluster (`min-width: 0`) is compressed below its content width. This is the half the previous version could not see at all, and the direct cause of "controls overlapping each other".

Both together = "the user would see overlap or clipping", which is the definition of "does not fit".
