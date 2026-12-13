# useHostPitchBridge.ts

Source: `frontend/src/features/hostPitchBridge/useHostPitchBridge.ts`

One execution of "REAPER pitch exchange": batching, chaining into one undo step, aggregation, feedback.

## Why this hook

There is more than one entry in the parameter editor (current track / inside selection / all), and the steps of "execute one exchange" must be **identical word for word** at each: batch size, undo grouping, result aggregation, failure wording. Copying it three times ends the way this repo has repeatedly suffered: three entries give three different results for the same clip.

## Why undo must be closed here

"All clips" is split into several commands (128 per batch). Each command pushes an undo point itself, so one undo press would step back only 128 clips — while the user triggered it with **one click**. `begin_undo_group` / `end_undo_group` is the repo's existing closing mechanism (folder import uses it too): writes inside the group no longer push points individually, and only one step remains after the group ends.

## Why feedback goes through the single status-bar slot

This operation has no window of its own and should not: it is a one-shot conversion whose result is "how many converted, how many skipped". The status bar is the only place in the repo for "the operation finished, mention it in passing" (shared with parameter-block write failures, same slot; see `paramBlockFeedback`).
