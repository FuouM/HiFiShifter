# editTelemetry.ts

Source: `frontend/src/features/session/editTelemetry.ts`

Structured telemetry for the edit pipeline: low-frequency, bounded, droppable.

## Why it is needed

Users reported "undo/split is unusable on the phone", while the diagnostics bundle showed hit counts of `split` / `undo` / `redo` at **0** — not that it did not happen, but that **no code recorded them at all**. So there was no evidence to align "the user says they pressed undo ten times" with "the backend says it received only one"; all that was left was guessing.

## Why not write logs directly in the reducer

During a drag the reducer runs every frame; calling `frontendLog` directly would drag the dedup table, the policy matrix and IPC serialization into the hot path. Here only one array push is done (O(1), no allocation besides the object itself), and a low-frequency flush on the UI side is the single exit.

## Why capacity is limited

Telemetry exists for diagnosis, not retention. When the buffer is full, drop the oldest — a gesture flushing out a thousand `gesture.frame` entries would only squeeze out the few that are really useful.
