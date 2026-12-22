# VibratoPreviewPane.tsx

Source: `frontend/src/components/layout/vibrato/VibratoPreviewPane.tsx`

Preview area of the vibrato window: tabs + canvas + readout + audition.

## Why a separate component

It serves two things at once ("what does this preset look like" and "what does it look like applied to the selection"); the sampling, rulers and audition buttons of the two differ, but **the canvas is the same one** — when switching tabs the element position does not change, React reuses it for the same type at the same position, so the canvas does not remount and its height does not jump. Keeping this in the window would make that 2000-line component 200 lines longer, and the tab logic has nothing to do with the preset-library logic.

## Why no library and no store

It only consumes "precomputed samples + callbacks": the samples are computed by the window with `buildVibratoPreview` / `buildAppliedPreview` (the difference in basis between the two paths stays there, from the same source as the "apply" write), and this component only draws and forwards gestures. So it can be rendered and tested on its own.

## Two rulers

Each of the two tabs carries its own `halfCents`: a preset waveform is only tens of cents, while the applied preview must fit the material's contour, a difference of two orders of magnitude in scale. Keeping each fixed (not recomputed during editing) is what makes "height = amplitude" hold — see the two fitting points in the window for the concrete rules.
