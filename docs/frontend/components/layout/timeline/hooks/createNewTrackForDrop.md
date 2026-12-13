# createNewTrackForDrop.ts

Source: `frontend/src/components/layout/timeline/hooks/createNewTrackForDrop.ts`

Shared orchestration for "dragged below the track area: create a new track and commit".

## Main content

Shared orchestration for two track-creation paths:

1. `createNewTrackForKernelDrop`: create a new track → move the clips to be committed onto that track → select the new track (serves the **move** path: dragged below all tracks).
2. `createTrackIdsForDrop`: create only `count` **empty** tracks and return their ids (serves the **copy** path: the copies' positions are decided afterwards by `duplicate_clips_bulk`, so creating the track must not move the original clips).

## Purpose

The old implementation inlined this logic in `useClipDrag`'s `createNewTrackForDrop` / `createNewTracksForDrop` (depending on that hook's event closures), which the kernel's gestures cannot reach. Rewriting it on the kernel side would produce **two track-creation semantics**. This project has already been bitten by the same duplication (the reason for extracting `copyClipsFromDrag` is exactly the same).

## Relation to other modules

- Upstream: `TimelinePanel`'s kernel drag commit branch (`targetTrackId === NEW_TRACK_SENTINEL`) and the `createNewTrack(s)ForDrop` dependencies injected into `copyClipsFromDrag`.
- Reuses: `addTrackRemote` (backend track creation) and `moveClipsRemote` / `moveClipRemote` (batch / single move). Commit semantics are the same as the old implementation.
- Independence: does not depend on React state; dependencies are injected as parameters so the caller can reuse its `sessionRef`.

## Design constraints

1. **Track creation failure must roll back**: first restore the clips to their original track / original start (the optimistic position was rewritten to the sentinel track during preview). Otherwise Redux would stay on a nonexistent sentinel track, and the clips would vanish from the view (drawn below the last row, unreachable by scrolling or clicking). The rollback uses a synchronous optimistic reducer, not an async thunk.
2. The new track id is resolved from the backend reply **by set difference**, rather than taking "the last track". With concurrent track creation or a changed backend return order, taking the last one would grab someone else's track.
3. The copy path **must not** reuse `createNewTrackForKernelDrop`: it would move the original clips to the new track, which stacked with the subsequent copy amounts to moving the original clips away (see the `createTrackIdsForDrop` comment).
