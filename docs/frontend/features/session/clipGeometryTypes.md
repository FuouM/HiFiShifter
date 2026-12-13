# clipGeometryTypes.ts

Source: `frontend/src/features/session/clipGeometryTypes.ts`

Clip source geometry types used by cross-window gesture snapshots.

## Why a separate module

The same projection serves two things:

1. The parameter editor's loudness baseline and dynamic gain mapping (only needs scalar fields for "at which moment the material lies");
2. Parameter block freezing (also needs source-domain structures such as takes / syllables / MIDI).

The publisher (the timeline) and the consumer (the parameter editor, possibly in another WebView) must use **the same field definition**. If the field list were written in two panels, adding a Take field would certainly change only one side, showing up as "the built-in window is right, the detached window lacks a piece".

This module describes only serializable pure data; it must not introduce waveform / waveformPreview, functions, or any object bound to a specific window. Gesture snapshots are sent as Redux actions through detachBridge.
