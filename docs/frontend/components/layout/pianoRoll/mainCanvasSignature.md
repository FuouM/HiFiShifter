# mainCanvasSignature.ts

Source: `frontend/src/components/layout/pianoRoll/mainCanvasSignature.ts`

Parameter editor · main canvas content signature (pure functions)

## Contents

Defines the type and comparison rules of the content signature of the main canvas (curves / selection box / morph handles / clipboard preview / center hint text).

## Purpose: why a separate module

The signature is the **sole criterion** for "repaint the main canvas or not"; either an omission or a misjudgment costs "layer stops updating". It was previously built inside `PianoRollPanel` as `[...].join("|")`, and `join` stringifies each object/array element to the literal `"[object Object]"` — so

    [{aBeat:4.1, bBeat:6.7}] and [{aBeat:40, bBeat:90}]  →  the same signature

cache hit, `drawPianoRoll` returns before clearing the screen, **the new selection box is not drawn and the old box does not disappear**; only a `null ↔ object` transition could change the signature, which exactly explains "the first selection is visible, selecting again does not update, and it suddenly updates when dragging to the edge triggers auto-scroll" (the scroll amount is a real signature primitive).

Collapsed items of the same kind fixed along the way: `paramMorphOverlay` (morph handle dragging likewise failed silently, measured: 3 points → 9 points with the same signature), `paramViewsRef.current`, `liveEditOverrideRef.current`, `clipPitchOverlays`, `referencePitchOverlays`, `secondaryParamViews`.

Another reason for a separate module: **this project's vitest runs in a node environment and may not import `.tsx`** (it would pull in Redux / localStorage indirectly via the barrel and crash); keeping it in the panel would make it untestable.

## Relationship to other modules

- Upstream: `PianoRollPanel` builds the signature on each paint; `drawPianoRoll` in `render.ts` consumes it.
- Independence: pure functions + types, no React / DOM / Redux dependency; unit-testable in a node environment.

## Design constraints

1. Compare item by item with `Object.is`, **not** by stringification: objects / arrays take part **by reference**.
2. Reference comparison can invalidate frame by frame because while a selection is dragged a **new object** is assigned every time (`selectionRef.current = {…}` in `usePianoRollInteractions`). A data source that is **updated in place** must not take part in the signature directly by object reference — with an unchanged reference the cache never invalidates (the curve stops refreshing). For in-place updates, an **explicit version number** must take part in the signature instead: the in-progress live override does exactly this (`liveEditOverrideRef.current?.version ?? 0`, the version is globally monotonically increasing, see `LiveEditOverride` in `useLiveParamEditing`). Both approaches are valid; what is forbidden is "mutating fields in place while still using the object reference as a signature item".
3. Under `Object.is`, `NaN` equals itself, which exactly avoids "repainting every frame when some input is constantly NaN".
