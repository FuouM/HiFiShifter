# paramBlockCommitError.ts

Source: `frontend/src/components/layout/pianoRoll/paramBlockCommitError.ts`

**Classification** of parameter-block write failures.

## Why it is needed

The old implementation squashed every failure into one sentence "parameter block operation failed" and guessed the cause with `message.includes(...)`. So a CAS conflict ("the world changed"), an invalid edit set ("the operation is illegal") and an IPC disconnect ("the environment is broken") looked like the same thing to the user, and none was retryable.

## Classification protocol

The backend's two prefixes are **protocol**, not text:

- `Conflict: ` — CAS failure. The world changed; it **can** be retried after refreshing the baseline;
- `Invalid: ` — validation failure. The operation is illegal, and retrying only fails once more.

Everything else is treated as a transport-layer problem (IPC disconnect / serialization failure), retried at most once after reconciliation.

## What it does not do

It decides no text, issues no notices and does no retrying — it only answers "what kind of failure is this".
