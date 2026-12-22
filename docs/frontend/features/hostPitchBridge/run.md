# run.ts

Source: `frontend/src/features/hostPitchBridge/run.ts`

Batching and result aggregation for "REAPER pitch exchange" (pure logic, easy to unit-test).

## Why batching

One command carries at most 512 clips (the hard limit of backend `pitch_bridge_clip_ids`), while "all clips" in a real project easily exceeds a thousand. Batching itself is not hard; the hard part is that **after batching it is still one operation**: the undo stack must have only one step and the report must have only one set of numbers. The former is closed by `begin_undo_group` (see `useHostPitchBridge`), the latter is this module's aggregation.

## Why each batch is 128 and not 512

Each clip requires one host chunk read on the actor thread (an export also writes back and makes the host rebuild the item). Cramming 512 into one command would stall the actor for several seconds within one heartbeat — during which parameter-line dragging and playhead polling all queue up. 128 is the compromise between "fewer round trips" and "the heartbeat is not stalled"; the cost of batching is only one IPC.
