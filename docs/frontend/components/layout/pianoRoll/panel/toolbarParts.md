# toolbarParts.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/toolbarParts.tsx`

Presentational parts of the parameter editor toolbar.

## Why a separate file

These components depend only on props — they look at no store, touch no ref and measure no DOM. They used to share a file with the nearly ten-thousand-line panel, and "what does a pill on the toolbar look like" could only be found past line 600 of the panel file.

## `ToolbarSlot` has moved

`ToolbarSlot` is now a primitive shared by both editors (`components/layout/shared/ToolbarSlot.tsx`), so the yielding mechanism has one implementation; otherwise "what was measured" and "what is drawn" would eventually diverge. This file keeps only the parameter editor's own pills. The reasoning below still applies to the shared primitive.

## Why `ToolbarSlot` is not conditionally rendered

The tier criterion relies on "trying show/hide tier by tier on the real row" (see `toolbarGauge`): if a yielded item disappeared from the DOM outright, the criterion would become **self-feedback** — the more is hidden the less content there is, the less content the less need to hide, so "downgrade → content narrower → upgrade" runs one round per frame and never converges (what the user sees is controls flickering back and forth). With always-mounted + changing only `display`, "the content at the same tier" is independent of "the tier itself", and the criterion is a pure function of width.
