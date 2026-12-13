# transportShortcuts.ts

Source: `frontend/src/features/session/transportShortcuts.ts`

The semantic verdict of transport shortcuts (play / pause / stop).

## Why extracted as a pure function

The semantics of these two shortcuts must align strictly with DAW convention, and they were once hurt by a "prevent duplicate trigger" fix — the idle branch of `playback.stop` was deleted wholesale (commit 77553e61), so the default binding `Enter` (labelled "播放 / 停止", play / stop) became a silent no-op when not playing, and the manual semantics the user reads (`回车`: play/stop) diverged from the actual behavior. With the verdict table placed here, the regression test (`transportShortcuts.test.ts`) can pin the table without starting the whole App component.

## Semantics (consistent with DAWs such as REAPER / VEGAS, and this project's established definition)

- `playback.toggle` (default Space) = **play / pause**: pressed while playing → pause, the play cursor stays at the **current play position**; pressed while idle → start playing from the cursor.
- `playback.stop` (default Enter) = **play / stop**: pressed while playing → stop, the play cursor returns to the **start position of this playback** (`playbackAnchorSec`); pressed while idle → start playing from the cursor (**this branch was the missing one**).

The only difference between "pause" and "stop" is where the cursor lands: the former stays in place, the latter returns to the start point.
