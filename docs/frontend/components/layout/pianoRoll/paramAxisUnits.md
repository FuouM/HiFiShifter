# paramAxisUnits.ts

Source: `frontend/src/components/layout/pianoRoll/paramAxisUnits.ts`

The **display unit** of the parameter editor's vertical axis ruler (ratio ↔ dB).

## Why this file is needed

The curve values of volume and dynamics (dyn) are **linear amplitude ratios** (1.0 = digital full scale). When reading curves, users often need dB more — and 1× is exactly 0 dB; the two are two readings of the same quantity and convert losslessly. Once "which unit to read in" is a user setting, tick labels and the hover popup must convert **from the same source**, otherwise the same position would show self-contradictory readings like "tick says −6, popup says 0.501". Conversion and parsing live in this module (pure functions, unit-tested) to avoid divergence.

## Why only the display unit, and tick positions do not move

The tick line's **value** (and its position on the axis) describes the data itself and is independent of how it is read; switching units changes only the label text. Tick geometry is therefore not rebuilt at all, only the text is recomputed, which also matches the intuition that "the user switches unit" and "the data did not change" (the curve does not jump).

## Relationship to the backend

Pure frontend display conversion, not part of rendering: the audio side always evaluates in linear ratio. The only persistence is the `paramAxisUnits` map in user settings (see sessionSlice).
