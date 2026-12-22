# usePianoRollFrameAssembly.ts

Source: `frontend/src/components/layout/pianoRoll/panel/usePianoRollFrameAssembly.ts`

The parameter editor's **frame assembly**: coordinate projection, waveform peaks, live override, curve layers and the sole draw entry.

## Why a separate hook

This segment used to be the longest single block in the panel model (2241-2726), and it describes just one thing: **what one frame is made of**. Axis projection → visible window → per-clip peaks → in-progress live override → curve / selection / clipboard layer descriptors → `drawRef.current`. These quantities are all "the next layer reads the previous one", with no intersection with the rest of the model's functions (toolbar, MIDI import, edit command dispatch); after the split, "how a frame is assembled" can be read as a whole for the first time.

## Ownership unchanged

All state remains in the panel (the call sites of `useLiveParamEditing` / `useClipsPeaksForPianoRoll`, the refs, and the write timing of `drawRef` all stay at their original relative positions). This hook only moves these statements into a sub-hook, so hook order, effect registration order and dependency arrays are **identical statement for statement** to before the split — which is also why the call site must stay fixed at its original place in the model.

## Division of labor with the model

The model is responsible for "which data exists", while this one is responsible for "what this frame draws". The model passes the axis projection, the layer-descriptor constructors and the draw entry through unchanged to the view layer (`sceneBuilders` / `drawFrame` still take them from the model's return value), so the view-side contract is unchanged.
