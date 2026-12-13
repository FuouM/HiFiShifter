# usePianoRollAxisWheel.ts

Source: `frontend/src/components/layout/pianoRoll/panel/usePianoRollAxisWheel.ts`

Wheel routing for the parameter editor's **left axis column** (keyboard column / value ticks).

The axis column is **outside** the scroll container, but the wheel semantics must be exactly the same as the main canvas: the same `getParamEditorWheelAction` decision (keybinding hit → action), the same y projection (the denominator is the **plot area** height `viewSize.h`, not the axis column height), and the same limits (`clampViewport`). The axis column therefore **defines no second semantics**: it only translates the event into one of four choices — "horizontal scroll / vertical pan / vertical zoom / horizontal zoom (intercept only)".

## Why moved out of the panel model

This 172-line handler used to sit between the auto-follow, audition and readout effects, but all its inputs are read-only (viewport refs + two setters + one dirty-marking entry) and its output is zero — it is **pure routing**. After moving it away, the model keeps only "the call sites of these four effects", and the axis column's wheel semantics can be read in full on their own for the first time.
