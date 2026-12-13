# copyClipsFromDrag.ts

Source: `frontend/src/components/layout/timeline/hooks/copyClipsFromDrag.ts`

Timeline · commit orchestration for a copy drag (shared function).

## Why it is extracted

This orchestration used to exist only inside `useClipDrag` (event-driven, depending on the local `drag` state). The timeline render kernel's `clip-drag` gesture goes through `onDragPreview` / `onDragCommit` and cannot get at `drag`. Rewriting it on the kernel side would produce **two copies of the copy semantics**. This project has already been bitten twice by the same kind of problem (the `highlight` omitted from `snapTimelineDetailed`, `moveSnapOffsetSec` hard-coded to 0), so it is extracted here as the single source of truth, called by both the old hook and the kernel panel.

## Boundary

Covers the section "target-track resolution → copy → select / playback cursor / automatic crossfade". It **does not include** the caller's state-machine cleanup (in `useClipDrag`: the rollback when "switching from move to copy mid-drag", ripple-follow reset, etc.). Those only make sense for the intermediate state within the same gesture, and kernel gestures have no such intermediate state.

## Dependency injection rather than direct closures

`createNewTrackForDrop` / `maybeSelectTargetTrack` and similar are local closures in `useClipDrag` (depending on that hook's other state), so they are passed in as deps. This keeps this module unit-testable and without a reverse dependency on the hook.
