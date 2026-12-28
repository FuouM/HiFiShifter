# alignment_tracker.rs

Source: `backend/hifishifter-capture/src/alignment_tracker.rs`

Turns the per-block candidate sets of `tape_index` into one anchor per feed stream, or into no anchor.

## Why a state over several blocks

One block of a repeated phrase fits several places. The next blocks remove the places that do not
continue the same way. The tracker keeps **all** `project_zero` values that still explain the feed and
locks only when exactly one is left and it has enough support (`ALIGNMENT_LOCK_MIN_FRAMES`).

## Rules

- The position reported by the host is **not an input**. A tie is never broken with it.
- A candidate is created only from a block candidate set, and dropped when the samples at its
  predicted position disagree (`ALIGNMENT_MIN_NCC`).
- A prediction outside the covered tape is "no evidence", neither support nor contradiction.
- More than `MAX_ALIGNMENT_CANDIDATES` is ambiguity, not a reason to keep the best ones.
- A new mapping-table revision or a new feed stream clears everything.
- A locked anchor that contradicts a later block is given up.

## Why a pure value

No atomics and no I/O, so every rule can be tested with plain numbers. The audio thread loads it from
the atomics of `StreamGeometry` before a block and stores it back afterwards.
