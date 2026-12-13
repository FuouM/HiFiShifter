# seekGesture.ts

Source: `frontend/src/components/layout/timeline/kernel/interaction/seekGesture.ts`

Phase semantics of the blank-area seek gesture (pure function, shared by the kernel and the panel).

## The problem to fix

While playing, pressing (or press-and-dragging) on a **blank position** of the timeline makes the playback cursor "flash back". The old implementation treated a press as an immediately committed seek (write `playheadSec` + call the backend), while the intermediate drag frames only wrote the optimistic value and did not call the backend. So the frontend `playheadSec` and the 30Hz playback polling (`syncPlaybackState.fulfilled` overwrites it with the engine's actual playback position) repeatedly fought over the same field. The visual interpolation does a hard reset for "non-polling writes" and 1x extrapolation for "fresh polling samples"; when the two kinds of writes arrive alternately, the cursor jumps back and forth between the pointer position and the engine playback position (a period of about 33ms).

## Target semantics

In the playing state:

- Press: **do not move** the playback cursor (only keep the "blank click" selection semantics);
- Drag: **do not move** the playback cursor;
- Release: jump the playback cursor to the release position and **continue playing** (the backend seek does not change is_playing).

The non-playing state keeps the existing behavior: jump on press, preview every frame while dragging, commit on release.

## Why the phase is made explicit

The kernel used to pass back only a `commit` boolean (true for both press and release), so the panel could not tell "press" from "release" and so could not let only one of them write the playhead. The phase is this module's input contract; the policy table lives here, so the regression test (`seekGesture.test.ts`) can pin it without starting the kernel or React.
