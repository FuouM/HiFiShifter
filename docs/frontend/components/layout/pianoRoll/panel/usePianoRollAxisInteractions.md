# usePianoRollAxisInteractions.ts

Source: `frontend/src/components/layout/pianoRoll/panel/usePianoRollAxisInteractions.ts`

The three interactions of the parameter editor's **left axis column** (for the pitch parameter it is the piano keyboard column; for other parameters, value ticks).

The three paths share the same host element (`axisWrapRef`) and the same "y → parameter value" projection (the denominator is always the **plot area** height `viewSize.h`, not the axis column height):

1. **Audition**: for the pitch parameter, pressing a piano key sounds it (press / drag to change key / release to stop; window blur also stops, see the explanation in that effect); for non-pitch parameters no listener is registered at all — sounding against value ticks is pure noise.
2. **Unit toggle**: for parameters supporting linear gain ↔ dB, clicking the left axis toggles the display unit and persists it. When unsupported, no listener is registered either, and the click stays a no-op.
3. **Hover readout**: while the pointer is on the axis, gives the reading at that y (pitch gives only the note name, value ticks give the parameter value), coalescing setState per frame.

## Why moved out of the panel model

These three segments used to sit between the scrolling / sync / render-kernel effects, but they read only `editParam` / `axisWrapRef` / `viewSizeRef` / `pitchViewRef` and write no panel state (they write only a floating readout through a passed-in setter), so they are **pure input wiring** and can be moved away as a whole without touching any other feature.
