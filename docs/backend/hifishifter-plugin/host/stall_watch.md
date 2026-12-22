# stall_watch.rs

Source: `backend/hifishifter-plugin/src/host/stall_watch.rs`

A sampling stall watchdog: it gives a name to "a host call that never returns".

## Why it must exist

`HostCallGuard` and `AraCallbackGuard` both measure elapsed time in `Drop`. A call that
**never returns** never drops, so the evidence it leaves is "not a single warning in the log".
In two hung field REAPER sessions both
`[host] call ... exceeded` and `[ara] callback ... exceeded` appeared **0 times**: that did not
mean "no problem", it meant "invisible".

## Why sampling instead of a timeout timer

A timer would have to hang off the **measured thread** to fire, and that thread is the stuck
one. Only **another** thread that periodically reads the table can observe "this entry has not
been returned for a long time".

## Why `progress_marker`

Release backtraces only carry symbol names, and we cannot safely take another thread's stack
from a different thread. As a fallback, the measured thread writes a static string at each
stage entry (one TLS write, nanoseconds) and the watchdog prints it. The log can then say
"stuck in remap_and_log -> prepare_renderers" instead of only "stuck for 12 seconds".

## Why a fixed-slot table instead of `Mutex<Vec<_>>`

Registration happens on the **host UI thread** (every host call registers). A single `Mutex`
contention would turn "measurement" into a new source of blocking, which is exactly what we
want to remove. Fixed slots plus atomics: registration is one CAS, reading is one sequential
scan.

## `STALL_SLOTS`

Host calls nest (a host callback calls the host again), but measured nesting depth is a
single digit. 64 slots is about one 2 KB sequential scan, which is negligible at 1 Hz
sampling.

## `DEFAULT_STALL_MS`

2000 ms: the order of magnitude at which Windows paints a window as "not responding", while
normal host calls (one `get_timeline_state`, one `SetItemStateChunk`) finish within tens of
milliseconds.

## `LOCK_STALL_THRESHOLD`

A lock wait of this length dumps the whole table (`[lock] thread=... waiting ... at ...`).
It is shorter than the host-call threshold (2 s) because the normal upper bound of taking a
lock is **milliseconds**: the longest critical section in this repo is millisecond-scale.
Waiting a full second can only mean "someone holds it while doing something slow" or a
self-deadlock, and both should be named before the host is painted "not responding".

## `THRESHOLD_UNSET`

0 cannot be the "threshold not initialised" sentinel because 0 is a **legal value** (it turns
the watchdog off). Using it as "environment variable not read yet" would make "off" be re-read
as the default on the next query, so the switch would appear to do nothing.

## `unsafe fn join`

Safety: pointer and length are only written by `split`, which accepts only `&'static str`, so
the restored slice points at bytes valid for the whole process lifetime.

## `StallTicket`

Why it is separate from `HostCallGuard`: the guard answers "am I inside a host call", this
type answers "how long has this call been running". Both have the same lifetime, but one must
be visible to another thread while the other only needs a thread-local. Merging them would tie
"visibility" to `Drop` semantics.

## `mark`

Cost: one TLS read plus two atomic writes (only when a slot exists); without a slot it is one
TLS read. It is allowed on any path, including a possible future audio thread.

## `stalled`

It is a pure read rather than an "event" because both the watchdog thread and the tests need
it. Separating "decide" from "write the log" lets tests pin the criterion without a log
backend.

## `stalled_named`

Tests run in one process, in parallel by default; looking at only "the first stall" would be
disturbed by slots of neighbouring tests. Filtering by name lets each test assert only the
entry it registered.

## `ensure_watchdog`

Lock waits are checked before host calls: the most common field hang is "someone holds a lock
and never lets go", and that is not a host call, so it is not in the table. See `lock_watch`:
registration happens **before blocking**, so "never acquired" is visible there.

The stall is logged at Error level because it is a verdict that "the process is losing
responsiveness", not a hint.

The writer is flushed to disk because the most expensive part of a hang site is "the last
stretch", and a 64 KiB buffer swallows exactly that (the log tails of two `AppHangB1` hangs
were one ordinary-looking startup line). Since this criterion knows the process is losing
responsiveness, every line already written must reach disk first: evidence matters more than
bandwidth.

## Test: a call that never returns is named

Invariant: a call that is never returned is named by the watchdog together with the last stage
it reached. In both hung sessions there was no warning at all, because `Drop`-style watchdogs
cannot see "never returns"; this test turns "invisible" into "visible".
