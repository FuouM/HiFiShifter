# paramBlockFailureReporting.ts

Source: `frontend/src/components/layout/pianoRoll/panel/paramBlockFailureReporting.ts`

The **only** reporting entry for parameter-block failures (call-site side).

## Why this layer is needed

The write layer (`useParamBlockPersistence`) already reports by category: rejected / conflict / transport / silent each have their own text, tone and display duration. Yet in the old implementation every `await commit(...)` call site also `catch`ed on its own and popped a "parameter block operation failed" — `paramBlockFeedback` is a **single slot**, so the later-published generic red bar **necessarily overwrites** the earlier categorized message. The user then always saw only that one sentence, and the real cause was swallowed.

This module separates the two things a call site is allowed to do:

1. {@link reportParamBlockWriteFailure}: the write layer has already reported; here it **only writes diagnostics** and issues no user-visible notice;
2. {@link reportParamBlockLocalRejection}: a local pure-function plan failed (pre-check / split too close / create failed) — such failures **never initiated a write**, so the call site must report a warning.

## Symptom of violating the boundary

Issuing another feedback in a write-failure branch ⇒ the categorized message is overwritten by the generic red bar, and the user sees "parameter block operation failed" even though the edit actually succeeded.
