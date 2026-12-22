# viewportReplay.ts

Source: `frontend/src/components/layout/pianoRoll/viewportReplay.ts`

The pure decision for viewport-bus **replay** (extracted from `usePianoRollInteractions`).

## What replay is for

Each gesture's landing point is determined by "live kernel viewport + pointer position". When scrolling / zooming with the wheel during a drag, the viewport changes while the pointer does not move; without replay the dragged object stays at the old landing point, detached from the cursor, until the user moves the mouse once more to snap it back (the user-reported "scrolling / zooming during a drag causes offset"). So after a viewport commit a `pointermove` is re-issued at the latest pointer position.

## Why the decision must be separated out

A replay is a **synthetic** event, and it must "look like" a real input, otherwise the gesture makes wrong judgments. Two pitfalls were hit here, both manifesting as "when drawing `volume` / `dynamics` with the draw tool the pressed point is there, but the drag trail is not drawn at all":

1. **Button state lies**: replay once reused the `buttons` of "the most recent `pointermove` event". But after the press and before the first real move, that "most recent" is **the hover event from before the press** (`buttons === 0`). Each gesture's move handler uses `buttons` as the criterion for "is the button still down" (e.g. `(ev.buttons & 1) !== 1 → onUp()`), so the replay was judged "the user released": the stroke ended on the spot, all listeners were removed, and only the pressed point was committed. **Button state can only be taken "now", never the one carried by some event** (see {@link ViewportReplayInput.pressedButtons}).
2. **Treating "repaint" as "viewport change"**: replay hangs on the bus's `subscribe()`, while `invalidate()` (forced repaint, projection unchanged) also paints all subscribers. So any forced repaint could inject a replay — when drawing `volume` / `dynamics`, the waveform repaint that happens **every frame** necessarily injects one, forming a self-excited loop `invalidate → replay → move → invalidate`.

Both judgments are consolidated here and pinned by unit tests (see viewportReplay.test.ts): such problems raise no error, they only make things "occasionally fail to draw", which eyeball regression cannot hold.
