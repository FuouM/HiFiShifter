# importSelection.ts

Source: `frontend/src/features/session/sessionSlice/importSelection.ts`

Selection hand-off after an import completes.

## Why not simply `selectedClipId = newClipIds[0]`

The parameter editor is scoped by **root track**. Unconditionally selecting the new Clip at import time would also switch `selectedTrackId` to the track group of the new Clip; the curves the user just edited change from "the current track's parameters" to being re-fetched as "another track's parameters" — it looks like the parameters were overwritten by the new Clip.

This function is responsible only for selection:

- new Clips always enter the multi-selection, so the user can see "what was imported";
- when there is already a valid selected Clip, keep it as the parameter editor's anchor;
- only when nothing is selected is the new Clip set as the single selection.

When the user really clicks a new Clip it still goes through `setSelectedClip` / `selectClipRemote`, and only then is the root switched.
