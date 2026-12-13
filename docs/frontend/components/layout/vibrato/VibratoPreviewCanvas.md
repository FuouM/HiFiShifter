# VibratoPreviewCanvas.tsx

Source: `frontend/src/components/layout/vibrato/VibratoPreviewCanvas.tsx`

Waveform preview canvas of a vibrato preset.

## Why it must exist

Without it, users tune the preset editor **blind**: depth, rate, fade-in and irregularity are pairwise coupled, and numbers alone cannot predict how it sounds. This draws the real output of `buildVibratoCurve` and redraws immediately when a parameter changes.

The vertical axis is scaled to the preset's **own** amplitude (see `previewScaleCents`): scaling by the parameter range would make a 30-cent vibrato a straight line. The real amplitude is expressed by the readout beside it.

## Editable

Once `handles` and gesture callbacks are passed in, the canvas is upgraded from "read-only rendering" to "what you see is what you edit": dragging the left/right handles changes fade-in / fade-out, dragging the body changes phase and depth. Gestures only report the **region and pixel displacement**; the concrete field conversion is done by the pure functions in `vibratoPreviewGestures.ts` — the canvas does not hold the draft.
