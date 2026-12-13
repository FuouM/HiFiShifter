# useFrameCommit.ts

Source: `frontend/src/ui/useFrameCommit.ts`

Frame-coalesced commit for wheel value adjustment.

## Why the capability layer must build it in

`AppSelect` / `AppNumberField` / `AppSlider` made "adjust the value by wheel" a default capability of every control — but never asked "what is the cost of a change on this control".

The cost can be large: the `onValueChange` of the "grid spacing" dropdown in `Snap/Grid settings` dispatches a **synchronous Tauri command** (`set_project_timeline_settings`), and that command rebuilds the whole metronome click table (up to 2 million entries + a stable sort), and with a Tempo Map it also clones the entire timeline and pushes an undo record. Synchronous commands run on the **UI thread** (Tauri 2.10: only `async fn` goes to the thread pool), so **one wheel gesture = one UI-thread block per notch**, accumulating to about 5s of message-pump starvation, at which point Windows decides "not responding". Reproducible in measurement.

In the old implementation this dropdown **had no `onWheel` at all** — the capability layer wired it up, and thereby turned this path from unreachable into reachable by default. So throttling cannot rely on caller discipline and must be borne by the capability layer.

## Approach

Commit at most once per frame, and **accumulate steps** within a gesture: N consecutive notches produce 1 commit, with the value going all the way in one go. The accumulated value lives in a ref and **not in state** — the displayed value always comes from the external truth, so when the backend rejects, there is no split of "the UI shows A, the project is actually B".

It shares an origin with the BPM field of `ActionBar` (`utils/commitOncePerFrame.ts` + the gesture accumulator); having moved into the capability layer, all controls now get it automatically.
