# usePianoRollViewport.ts

Source: `frontend/src/components/layout/pianoRoll/panel/usePianoRollViewport.ts`

The parameter editor's **viewport**: scroll position / zoom / synchronization with the track timeline.

## Why a separate hook

This group of state used to be scattered in the front part of the panel model, interleaved with a dozen unrelated features (selection, drawing, clipboard, vibrato…), but it is actually one machine: the two states `scrollLeft` / `pxPerSec`, four mirror refs, one shared viewport subscription, one layout effect that "measures the horizontal offset between the two panels", and the rAF atomic commit of zoom. They write each other's refs and read each other's "kernel truth", and any change must take care of the others at the same time; after the split, this chain can be read as a whole for the first time.

## Ownership unchanged

State still belongs to the **panel** (remounting the panel resets it to zero, as before the split); here only the declarations are moved into a sub-hook: call site, hook order and dependency arrays all stay in place, so rendering behavior is byte-for-byte identical to before the split.

## Known impact on lint

After refs change from "results of `useRef` in this function" to "the return value of another hook", `react-hooks/exhaustive-deps` can no longer prove their reference stability, so effects in the panel model that use these refs each gain one missing-dependency warning. That is a **false positive**: the identity of the ref objects is exactly the same as before the split (identical within one render), and there is no need to change the dependency arrays to silence it.

## Coordinate convention (must be known before reading this file)

**Draw coordinates** are the position corresponding to x in the parameter editor canvas, and **native coordinates** are the scroll position of the track timeline; the two differ by a `timelineOffset` (see the measuring effect below). All cross-panel writes must first be converted back to native coordinates, otherwise the two panels are permanently misaligned.
