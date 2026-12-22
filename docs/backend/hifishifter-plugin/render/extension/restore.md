# restore.rs

Source: `backend/hifishifter-plugin/src/render/extension/restore.rs`

Progress bookkeeping for persisted-state restore: the `RESTORE_*` readings and
`RestoreProgress`.

## `RESTORE_WAIT_WINDOW`

The upper bound on how long the host graph may stay **completely unchanged**; beyond it
the UI reports "not received" and the restore switches to slow retries.

Why a bound is required: with "identity mismatch means keep waiting" and no deadline, the
payload hangs forever and the UI says "waiting" forever, while `encode_archive` treats the
state that was **never merged** as authoritative and writes it back to disk. The user sees
"parameters are gone" with not a single error line in the log.

Why 10 seconds, counted as "the host did not move": when a project is reopened the host
typically delivers geometry within a few hundred milliseconds to a few seconds. The old
implementation counted **our own poll attempts** (`RESTORE_GIVE_UP_ATTEMPTS`), so the
faster the UI refreshed the faster the budget burned: a 10 s window could print 38.2 s,
a number that was neither "how long we waited" nor "how long the host was idle". There is
now a single origin: the moment the graph signature last changed.

## `RESTORE_RETRY_INTERVAL`

Retry interval after "not received" was reported. Giving up only changes the **UI
reading** (from "waiting" to "not received"); the payload itself must be kept, because the
host may send the geometry later, and one merge then recovers all user parameters.

## `RestoreProgress`

One struct rather than three atomics: "how long waited / did it change / was it reported"
must be read and written together, otherwise we are back to the previous version's state
where three counters were combined into one number.
