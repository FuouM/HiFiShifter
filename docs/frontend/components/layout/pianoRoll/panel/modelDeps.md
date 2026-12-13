# modelDeps.ts

Source: `frontend/src/components/layout/pianoRoll/panel/modelDeps.ts`

The **captured-value types** exposed by the panel model.

## Why this file is needed

The model's type is `ReturnType<typeof usePianoRollPanelModel>`, while the extracted executors (`editOperations` / `sceneBuilders` / `drawFrame` / `pitchReferenceOps` / `useMidiImport` …) each must declare "which fields of the model I need". If they wrote `Pick<PianoRollPanelModel, …>` directly, type checking would wind into a cycle: model return type ← the types of those functions ← `Pick<model return type>` ← model return type. **With one or two modules TS can still cope, but with one more the whole chain degrades to `any`** — the symptom is a wall of implicit any in downstream files (hit in practice during this round).

So this field-type file is placed separately: it references only each field's **declared type**, not the model itself, which breaks the cycle. Extracted modules write `Pick<ModelDeps, …>` and still declare only the fields they actually use.

## How to maintain

This file is a **generated artifact** (the TypeScript compiler API reads the declared type of each binding from the model). To add a field: expose it in the model, regenerate, and finally add it to the module's `Pick<>`. Hand edits drift from the model — once a field type is wrong, the cycle returns in the form of "implicit any".
