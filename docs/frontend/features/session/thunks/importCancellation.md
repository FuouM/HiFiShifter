# importCancellation.ts

Source: `frontend/src/features/session/thunks/importCancellation.ts`

The cancellation gate of a "multi-step import".

## Why it must exist

The per-file loop of a directory import lasts several seconds (longer with thousands of files), and `begin_undo_group` only "merges many commands into one history entry"; it **does not stop the user from undoing in the meantime**. After the user presses Ctrl+Z, if the loop keeps importing clips onto the already-vanished trackId, the backend `add_clip` will conjure up a "Track" out of nothing when the track does not exist — the undo stack is then written into "something new appears again after undo", and the user can never get back to before the import.

## Why module-level and not Redux

The gate must be **read synchronously by the loop's next iteration**, while Redux dispatch is asynchronous; and it only serves these loops and takes part in no rendering. The same reason as `selectionEditInFlight`.

## Why a "generation" and not a token per loop

One directory import may **delegate** to `importMultipleAudioAtPosition` (when no track group is built), and the delegated loop cannot get the initiator's token. The generation is global: every loop records the current generation when it starts, `cancelActiveImports` adds one, and every in-flight loop's next iteration discovers "the generation changed" — the delegation relationship needs to pass nothing along.
