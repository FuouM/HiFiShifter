# vocoder_ort_session/build_lease.rs

Source: `backend/hifishifter-kernel/src/vocoder_ort_session/build_lease.rs`

The global session build lease (single-flight build window), diagnostic runs and prewarm verdicts.

## `BUILD_LEASE` (global session build single-flight)

Why a global single-flight is required: DirectML's D3D12 device creation and first inference cannot
run concurrently with other DML operations. Measured: two fatal concurrencies both hang at the
driver level (render progress stuck at 0% forever):

1. two threads creating a DML session concurrently;
2. one session running its first inference (smoke test) while another thread creates a new session.

At startup the build / smoke test of the three models is done sequentially and has never hung; the
single flight reproduces that safe pattern. A hang is bounded by the smoke test timeout
(SMOKE_TEST_TIMEOUT, 10 s for DirectML): after the timeout `disable_directml` makes later builds
go to CPU immediately, and a thread waiting for this lock waits at most one timeout period (it is
not stuck forever).

Discipline: while holding this lock you must **never** lock a module's session container (the
holding time of the container lock must stay at the microsecond level). Per-module flow: quick
check under the container lock (released at once) -> build + smoke test under this lock -> write
back under the container lock.

Session build lease: holder ticket (0 = idle). The high bits of the ticket are the acquisition
time (Unix milliseconds).

Why not a `Mutex`: there are measured cases where a build thread **hangs forever** (ORT / DirectML
hangs at the driver level and no timeout can interrupt it). Once a `Mutex` is held by such a thread,
session building and rendering threads of the whole app block forever, which shows up as render
progress stuck at 0%. A lease-style lock lets later requests **preempt** after the holder is far
past its lease and log it, so the app can always recover.

## `LEASE_STEAL_AFTER`

Why it must be an upper bound of "worst build + slowest single round": the heartbeat is only
called between inference rounds (including warm-up rounds), and between two adjacent heartbeats
there may be: strict build 10 s + smoke test 10 s + fallback build 10 s + smoke test 10 s + slowest
single inference round 120 s. A threshold below this interval would judge a "slow but alive"
holder dead, and a wrong preemption leads to exactly the driver-level hang this lock guards
against. 240 s leaves twice the margin.

## `process_start`

Tickets are only meaningful inside this process and are never persisted, so a monotonic clock is
used instead of Unix time: a forward system clock jump (NTP) would inflate the "holding duration"
past the preemption threshold and wrongly preempt a healthy holder, and a wrong preemption leads to
exactly the driver-level hang this lock guards against.

## `LEASE_HELD`

The **ticket** held by this thread (0 = none), the re-entrancy criterion.

Why store a ticket and not a bool: the lease can be preempted. If it only recorded "I once held it",
this thread would still be recorded as the lock holder after being preempted, a nested acquire
would get an unprotected empty guard and go build a session directly, reopening the two fatal
concurrencies. Only a ticket can detect "my lease is no longer in my hands" and honestly compete
again on the normal path.

Why it must be re-entrant: a diagnostic run now holds the lease for the **whole** run (see
`begin_diagnostic_run`) and calls the build path inside it. If it were not re-entrant, the nested
`acquire_session_build_lock` would see "the lease is taken" (the holder being itself) and fail after
waiting out the timeout: pure self-deadlock.

## `SessionBuildLease::heartbeat`

Why it is needed: the preemption threshold `LEASE_STEAL_AFTER` wants to answer "how long since the
holder made progress", but it reads the **acquisition time**, so a **legitimate but slow** holder
(benchmarks were measured at 31 to 134 seconds) would be judged stuck at the threshold and
preempted. The consequence of preemption is the very reason this lock exists: two threads creating
a DML session concurrently, or creating a session while another one is running inference, both hang
at the driver level. With heartbeats, "running long" and "stuck" are really distinguishable.

## `SessionBuildError`

Why a type and not a string: prewarm (`prewarm_verdict`) and the thread-local cache of nsf both
need to distinguish "cannot build **now**" from "cannot be built at all": the former is not booked
and may be retried, the latter makes the whole render chain skip. The previous implementation
classified by a **substring** of the error text (matching "session build lock busy") and was
stopped by the structured-error gate of `check-ffi-guards.py`: protocol semantics of this
repository must travel in structured form (see the header note of
`scripts/checks/baseline-error-contains.txt`); strings are only for display.

## `acquire_session_build_lock`

Bounded acquisition of the global session build lease (used by each module's
`get_or_init_shared_session`):

- while waiting it logs a warning every 5 s (the log can directly point to "stuck on the session
  build lock");
- after `timeout` it returns `SessionBuildError::Busy`; the caller's session load fails, so that
  clip fails and the **render pass keeps advancing** (instead of the whole chain stalling), and the
  next request retries;
- a holder that has not released after `LEASE_STEAL_AFTER` is **preempted** (ERROR log), so the app
  never permanently loses its ability to render because of one stuck build.

Re-entry: if this thread already holds the lease, return a non-releasing empty guard and never wait
for ourselves. But the TLS stores the **ticket**: if the lease was already taken by someone else (it
does not match our ticket), the record must be cleared honestly and the normal path competed on; a
bool criterion would hand out an unprotected empty guard here.

Preemption: after a successful preemption this thread is the new holder and must hand out the
guard. If it did `continue` here instead of `return`, the next round would see the ticket it just
wrote itself, `CAS(0, ..)` would never succeed again and waiters would only wait out the timeout and
fail, while the lease sat on an ownerless ticket (the original holder cannot release it and the
preemptor did not get a guard); every later session build would fail until the process restarts.

If the CAS fails (it was just released / taken by someone else), fall to the timeout check and the
50 ms sleep below, and retry in the next round with the latest state.

## `DiagnosticRun`

A diagnostic run owns the session build **for its whole window** (building the session + all timed
inference).

Why it must be held for the whole window and not only while building the session: this module has
already written down the two fatal concurrencies (see `BUILD_LEASE`): two threads creating a DML
session concurrently, or another thread creating a session while one session is running its first
inference, **both hang at the driver level**. The benchmark hits both: it takes no lease while
building its own sessions, nor while running inference. It used to run on the "command thread" and
was happened to be protected by that single thread; once it moves to an independent thread (the
plugin's slow lane), this window turns from "a few milliseconds, occasionally" into "31 seconds,
certainly". So the precondition of "moving the long task away" is to close the window first.

## `begin_diagnostic_run`

Why it fails when it cannot get the lease instead of queueing: a diagnostic is an action the user
triggers actively and it comes with its own "running" indicator. If another diagnostic is already
running, making the second one silently wait for two minutes is worse than telling the user
directly that "one is already running".

## `prewarm_verdict`

Which prewarm failures do **not** amount to a conclusion of "the model is unavailable".

Why it must exist: prewarm caches its result in each module's `PREWARM`, and
`is_available() == false` makes the render chain **skip entirely** until restart. So "the user
happens to start a benchmark before prewarm finishes" would become a permanent outage: prewarm waits
for the lease until the 20 second timeout -> caches Err -> the model is judged unavailable. These
two kinds of failure answer "cannot build **now**", not "cannot be built at all", so they are not
booked and the next attempt is allowed.

Why only "lease busy" counts: a diagnostic run now holds the build lease for the whole run (see
`DiagnosticRun`), so prewarm may time out waiting on it. The criterion is a type match, no longer a
string: the classification holds at compile time and rewording no longer affects the decision.
