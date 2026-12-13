# interactionSlice.ts

Source: `frontend/src/features/session/interactionSlice.ts`

Cross-window transient interaction state.

## Why this slice is needed

A detached window is another JS context: module-level bus / Map / boolean each have a copy in a satellite window. Previously "the timeline publishes a gesture snapshot → the parameter editor reads it" went through clipGeometryPreviewBus: the built-in window was correct and the detached window never read it. Once the transient state that must cross windows is put into Redux, it naturally reuses the snapshot and action replication of detachBridge:

- action order and optimistic clip updates are in the same queue, so begin preview comes before the first geometry write;
- when a satellite joins late, the snapshot carries the current gesture;
- no second IPC protocol is needed, and no echo/retry logic.

## What should not go here

Persistent / undoable / project data still belongs to session; same-window per-frame visual signals (viewport, playhead interpolation) still belong to module-level buses. Only "cross-window and short-lived" state goes here.
