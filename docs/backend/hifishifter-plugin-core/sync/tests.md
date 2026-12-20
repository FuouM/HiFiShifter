# sync/tests.rs

Source: `backend/hifishifter-plugin-core/src/sync/tests.rs`

Notes for the lock tests. See `docs/backend/hifishifter-plugin-core/sync.md` for the design.

## `a_reentrant_lock_names_itself`

Invariant: re-entry is named, not frozen silently.

Why it deserves a test: a self-lock is the only defect shape in this repository that compiles,
passes every test and still hangs in the field. If the probe is ever made silent (say, someone
finds the panic too noisy), this test goes red immediately.

## `a_slow_lock_site_is_reported_at_most_once_a_second`

Invariant: slow-lock readings are rate limited.

Why: `lock_or_recover` is the single entry for more than six hundred lock sites. If the probe
had no noise floor, one site that is "slow every frame" would fill the log. This repository
already hit that shape twice (185 `inventory.aborted` lines and 16 769
`region->item binding` lines). Repeated readings from the same site carry no new information.

## `a_poisoned_mutex_that_was_busy_still_reports_recovery`

Invariant: poisoning is reported under contention too.

Why it must exist: the consumer of `lock_or_recover_checked` is the path that takes the editor
timeline and modifies the host project. Reporting `true` means refuse the write-back, reporting
`false` means modify the DAW from a possibly half-written state. `try_lock` only returns
`Poisoned` when called on an unlocked poisoned mutex; when another thread holds it, it returns
`WouldBlock` first and only the following `lock()` returns `Err(Poisoned)`. If that branch
hard-coded `false`, poisoning would be swallowed exactly when someone contends.

The shape seen in the field: `a_poisoned_editor_timeline_refuses_host_edits` passes when run
alone and fails occasionally in a full parallel run, because in parallel the lock is sometimes
held by someone else.

Why the worker holds the lock for a short time instead of a channel handshake: a handshake
would deadlock the test itself: the main thread waits for `lock_or_recover_checked` to return
before sending "you may release", while the worker waits for that message before releasing.
A time-limited hold turns contention into a deterministic event, and the test has no second
waiting edge.

## `an_uncontended_lock_takes_the_fast_path`

The fast path must really be the successful `try_lock` branch: taking the same lock repeatedly
must not read the clock every time, let alone write a log. That is not directly observable, so
the test pins its observable precondition: an uncontended acquisition always succeeds and never
enters the slow path.
