# pitchReferenceOps.ts

Source: `frontend/src/components/layout/pianoRoll/panel/pitchReferenceOps.ts`

Reference pitch, vibrato extraction and MIDI export: a few commands that "hand the current edit result out".

## Why a separate file

What they share is **reading a large area of current state and producing one thing** (a reference curve / a preset / a MIDI file), rather than changing state or arranging layout. The difference from `editOperations` is that that one writes parameter frames while this one only reads.

## How dependencies are obtained

Captured values are packed by the model and passed in (`Pick<ModelDeps, …>`, derived by AST scan), and function bodies are moved over as is.

## Why return types must be annotated explicitly

The model type and this file's parameter types must not form a cycle, otherwise TS degrades the whole chain to `any` (see `modelDeps.ts`). Annotating the return type cuts the cycle.
