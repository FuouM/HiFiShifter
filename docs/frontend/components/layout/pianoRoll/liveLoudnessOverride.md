# liveLoudnessOverride.ts

Source: `frontend/src/components/layout/pianoRoll/liveLoudnessOverride.ts`

In-progress live override → a "loudness curve view" the waveform amplitude mapping can consume.

## Why a separate module

The parameter editor waveform's amplitude mapping is **lazily evaluated**: while building the envelope for each column, the geometry layer repeatedly asks for the current live override (the volume / dynamics curve being edited). In-column gain slicing raises the number of queries to at most 32 per column — in a typical window of 2112 columns, **one geometry rebuild makes about 68,000 queries**.

The naive implementation (re-projecting on every query and creating a new view object) cost ~26ms/frame on this path, the root cause of the user-reported "stutter when editing volume/dynamics". This module reduces it to:

- **Projection cached by (override object, window, buffer version)**: when none of the three changed, the previous array is returned directly (`projectLiveEdit` already caches by the same criteria internally; here only the **array identity** needs comparing once more — zero allocation, zero string operations);
- **View object reuse**: in steady state each query does only a few identity comparisons;
- **The view holds the projection array itself**, so in-place updates of the buffer are **immediately visible** to sampling — the waveform does not stay at the drag start.

## Semantics

The projection array is aligned with the **current parameter window** (start and step taken from the window), while the mapping samples by absolute frame, so both must be resolved. After editing ends this view returns null, and callers fall back to the whole-project snapshot curve.

## Relationship to other modules

- The parameter ownership rules (the `volume` literal, the historical alias of `dyn`) are consolidated in `useLoudnessCurves` (`liveOverrideParamMatches`); this module only does "cache by identity + lazy invalidation".
- The projection itself is consolidated in `strokeBuffer` (absolute-frame buffer); this module does not touch coordinate conversion.
- Consumer: `PianoRollPanel.readLiveOverrideFor` → `makeLoudnessAmplitudeMap`.
