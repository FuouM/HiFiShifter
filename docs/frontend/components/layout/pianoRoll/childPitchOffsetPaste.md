# childPitchOffsetPaste.ts

Source: `frontend/src/components/layout/pianoRoll/childPitchOffsetPaste.ts`

Helpers for computing child-track pitch-offset paste conversions.

This module centralizes the logic used by both the PianoRoll panel and the piano-roll interactions hook to convert a clipboard pitch curve into the per-child-track pitch-offset parameter values (either cents or scale degrees).

Exported functions:

- `resolveChildLineage(tracks, trackId)` - compute lineage from root's child down to the target track (excluding the root track itself).
- `buildChildOffsetPasteValues(args)` - given clipboard pitch frames and project state, compute the child-offset param values matching the project's internal representation.
