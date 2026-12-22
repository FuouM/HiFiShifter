# VibratoCycleEditor.tsx

Source: `frontend/src/components/layout/vibrato/VibratoCycleEditor.tsx`

Hand-drawn single-cycle editor.

## Why it is needed

The `table` waveform could previously only be produced by "extract from selection" — there was no entry for users who wanted to shape one cycle by hand. This fills the gap: the horizontal axis = one cycle (64 cells), the vertical axis = −1..1, with a center line and quartile grid; pressing and dragging writes at the brush position, and releasing completes one stroke.

## Two complementary gestures

Left button = per-cell brush (changes the shape); **right-button drag = whole transform** (horizontal → phase rotation, vertical → amplitude scaling), which does not change the shape and only adjusts where it sits and its amplitude. After drawing a whole curve cell by cell, "the shape is right but the whole thing is off by half a cycle" is the norm, and without a whole-transform tool one could only approximate it by smoothing (which changes the shape) or resetting (which loses the entire hand drawing). See `transformCycleTable` in `vibratoCycleEdit.ts` and the comment above it (why it is not a vertical translation).

## Relation to rendering

What is written into the draft is `cycle: { kind: "table", table }` — preview, audition, drag and apply, the whole pipeline supports it without distinction (this was the promise of the unified cycle model). Seamless wrap-around of the ends is guaranteed by the renderer (`sampleCycle` treats the table as a loop); the editor only highlights one cell at each left and right edge as a visual hint.
