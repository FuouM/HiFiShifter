# historyJump.ts

Source: `frontend/src/features/session/historyJump.ts`

The unified entry for "the history position was changed wholesale".

## What counts

Undo / redo / jump to a step in the "operation log", and open / new project — all replace the timeline as a whole with another snapshot (rather than making one small change on it).

## Why it must be closed into one function

These entries all have to do the same two things, and both must be done:

1. Veto in-flight multi-step imports (`importCancellation`) — otherwise the loop keeps pouring clips onto trackIds that have disappeared, corrupting the undo stack;
2. Notify the UI layer to reset the transient state that "describes the old timeline" (pitch analysis progress) — otherwise the status bar stays stuck at "analyzing pitch" while the analysis target no longer exists.

Writing it separately in each place, missing one place means "the status bar is stuck after undo".
