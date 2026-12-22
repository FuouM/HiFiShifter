# lock_watch.rs

Source: `backend/hifishifter-plugin-core/src/lock_watch.rs`

A table of lock waits registered before blocking. It gives a name to the scene where a hang
leaves not a single word in the log.

## Why the slow-lock probe is not enough

`sync::note_slow_lock` writes its line only after the lock has been acquired. Under normal
contention that is right ("waited 62 ms" is a useful reading). But the scene that really needs
an explanation is the lock that is never acquired: that line never appears, and the log stops
at the last unrelated INFO line before the hang. The log tail of the field session
`4d31ef6199f00c75` looked exactly like this: nothing after `STALL end_editing for 2212ms`.

## Why register before blocking and not use a timeout timer

A timer would have to hang on the stuck thread itself to get a chance to fire, and that thread
is the one that is stuck. Only another thread (the stall watchdog) scanning the table
periodically can observe "this entry has waited a long time and was not returned".

## Why fixed slots and atomics

Registration happens on every lock acquisition that really contends, including host threads
and the audio thread. One `Mutex` contention would turn the measurement into a new source of
blocking, which is exactly what is to be eliminated. Fixed slots make registration one CAS and
reading one sequential scan, lock-free throughout.

## `LOCK_WAIT_SLOTS`

The limit of simultaneous in-flight lock waits.

Why 32: the lock sites that really hang at the same time number in single digits (three in the
field). 32 slots are about a 1 KB sequential scan, negligible at 1 Hz sampling. On overflow it
does not register rather than overwriting: overwriting would replace a record that has waited
three seconds with one that has waited 1 ms, losing exactly the one that needs explaining.

## `LockWait`

One in-flight lock wait; `Drop` returns the slot.

Why RAII rather than "deregister manually after acquiring": blocking acquisition has two return
paths (acquired normally, acquired after poisoning), and a timeout may be added later. A
manual deregistration that misses one path leaves a fake "waited 40 minutes" record in the
table forever, and such noise makes people stop trusting the table.

### `LockWait::enter`

Registers one lock wait (with the watchdog off it does a single atomic read).

When to call: only after `try_lock` has already failed. An uncontended acquisition must not
pass through here: that is the hot path, and this does one CAS and one clock read.

## `stalled`

Scans the table and returns the first in-flight wait that exceeds the threshold.

Why it is a pure read: the watchdog thread and tests both need it. Separating "judging" from
"writing the log" lets tests pin the criterion without a log backend.

## `dump_if_stalled`

Prints every in-flight wait over the threshold; returns whether any line was printed.

Why the whole table and not only the first: a hang scene usually has more than one entry: A
holds X and waits for Y, B holds Y and waits for X. Reporting only the first would suggest
"only one victim", while the real conclusion is the cycle.

## `tests`

The invariant "a wait that is not returned is named, with location and lock name" is the core
of the test set. The hang shape in the field is "the process freezes quietly with not a word in
the log", and this test turns "invisible" into "visible".
