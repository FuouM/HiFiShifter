# usePianoRollScrollKernel.ts

Source: `frontend/src/components/layout/pianoRoll/panel/usePianoRollScrollKernel.ts`

The parameter editor's **scroll commit and kernel host**: same-frame landing of the layers + adoption of the native position + host lifecycle.

## Why a separate hook

This group used to be scattered in the middle of the panel model, sandwiched between viewport state (`usePianoRollViewport`) and draw assembly. But they are actually **the two ends of one machine**: one end is "land a position change onto the ruler / grid / canvas / waveform at once" (`applyScrollLayers`), the other end is "create the kernel host that drives these landings every frame". The `applyEdgeScrollLeft` / `syncScrollLeft` in between are all wiring between these two ends — any change must take care of the others at the same time.

## Ownership unchanged

The host reference, scroll position and mirror refs still belong to the **panel** (remounting the panel resets them to zero, as before the split); here only the declarations and assembly are moved into the sub-hook: call site, hook order and dependency arrays all stay in place, so rendering behavior is byte-for-byte identical to before the split.

## Coordinate convention

**Draw coordinates** are the position corresponding to x in the parameter editor canvas; **native coordinates** are the native scroller's `scrollLeft`; the two differ by a `timelineOffset`. Cross-panel writes must be converted back to native coordinates first (see the header of `usePianoRollViewport`).

## What this file is not responsible for

`paintNow` and `commitViewportNow` stay in the panel model: the former is referenced by `setPitchView` / `setParamViewport` in closures **before this hook is called**, and the latter is handed to `usePianoRollViewport` early in the form of a function declaration (see the note in the model). Both read only refs, so staying in place needs no extra wiring.
