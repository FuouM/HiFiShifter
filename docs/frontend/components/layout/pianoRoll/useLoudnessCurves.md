# useLoudnessCurves.ts

Source: `frontend/src/components/layout/pianoRoll/useLoudnessCurves.ts`

The data layer of the parameter editor waveform's "loudness automation snapshot".

## Why this independent data source is needed

The parameter editor's waveform is to be drawn as the **audible result**: `source peak × clip gain × volume(t) × dyn gain(t)`. This mapping is independent of "which parameter is currently being edited" (when editing volume, dynamics, pitch… the waveform should be the same audible result, see the amplitudeMap note in PianoRollPanel) — so it cannot reuse `usePianoRollData`'s `paramView` (which covers only the current parameter and is windowed with the viewport).

This hook fetches, once for the **current root-track group**, the whole project's:

- `volume` curve (the volume envelope the user drew; frames without data are filled with the default 1.0 by the backend);
- `dyn` curve (the user's target level; sentinels are already resolved into the original-sound baseline at the backend exit, and frames with no clip coverage are 0);
- `dyn`'s `orig` (the original-sound level baseline; an empty array when analysis is not ready).

The fetch uses an adaptive stride (the whole-project point count is capped at {@link MAX_SNAPSHOT_FRAMES}), so one request has a controlled size, and **horizontal scrolling / zoom does not trigger a refetch** — the waveform deformation follows scrolling with zero delay.

## Refresh timing

- `rootTrackId` / project frame count / frame period changes;
- `paramsEpoch` (incremented by any timeline update — set_param_frames / moving a clip / undo and redo all pass through here) and `refreshToken` (usePianoRollData's explicit refresh token, whose dyn_orig_updated listener takes effect for **all parameters** — when original-sound level analysis completes, the baseline goes from empty to present and the waveform updates accordingly).

A side benefit: fetching `dyn` frames in this hook triggers the backend's baseline assembly / scheduling (the dyn branch of get_param_frames), so the dynamics baseline also becomes ready in the background when the volume panel is open.

## Relationship to other modules

- Consumer: `PianoRollPanel` constructs `makeLoudnessAmplitudeMap` from the snapshot + live override;
- Backend: `get_param_frames` (binary mode, decoded uniformly by the API layer).
