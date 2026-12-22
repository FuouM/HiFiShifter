# penInput.ts

Source: `frontend/src/utils/penInput.ts`

Centralised decisions for digitiser tablet / pressure-pen (stylus / pen) input semantics.

## Main content

Extracts the judgement "was this PointerEvent produced by a stylus" into pure functions: pointerType classification, eraser / barrel button recognition, hover side-effect gating, and concurrent-pointer (palm rejection) decisions. All of them read only the fields of the input event, touch neither DOM nor React, and can be fully unit-tested in the node environment.

## Why this layer must exist

In WebView (Chromium) the `button` semantics of pen and mouse are almost the same (pen tip = 0), but pen has dimensions mouse does not:

- **Sensed-height hover**: before the tip touches, it keeps reporting pointermove / pointerover with `pointerType:"pen", buttons:0` — if these events are handled as "mouse movement", the timeline's hover cursor / preview jumps around before the user puts the pen down;
- **Eraser end**: contact of the pen's tail eraser reports `button:5` (`buttons` bit 32), and the old code recognised only 0/1/2, so the eraser was silently dropped;
- **Barrel button**: reports `button:2`, the same semantics as the mouse right button;
- **Palm**: when writing, the palm landing on the touch screen produces a second pointer (pointerType:"touch"); without rejection it would abort and take over the pen gesture in progress.

## Relationship with other modules

- Upstream: `usePianoRollInteractions`, `timelineKernelHost`, `pianoRollKernelHost`, `App` (splitter), `TrackList` and all other pointer entries call this module before dispatching gestures.
- Downstream: none. This module is pure decision and holds no state.
- Independence: pure functions + constants, depends on neither DOM, WebGL nor React.

## Design constraints

1. **Unknown pointerType is treated as a mouse** (lenient fallback): synthetic events with an empty-string `pointerType` (see the modifier-key synthetic pointermove of `usePianoRollInteractions`) and old test stubs must keep their original behaviour, and must not be unexpectedly intercepted because of this module.
2. **All decisions read only event fields.** When `pointerType` is missing, it degrades to pressure / tilt probing: real hardware pen events always carry `pressure > 0` or non-zero `tiltX/tiltY`, while a mouse's `pressure` is always 0.5 (when pressed). From this, a pen can still be recognised when the driver reports `pointerType:"mouse"` (WinTab pass-through mode) — to be conservative, pressure probing is done only when `pointerType` is explicitly missing (synthetic events), to avoid misjudging a real mouse with the left button held as a pen.
