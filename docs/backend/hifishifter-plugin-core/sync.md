# sync.rs

Source: `backend/hifishifter-plugin-core/src/sync.rs`

Lock poison recovery: it downgrades "some thread panicked once" from a permanent hang to
continued operation. Also holds the slow-lock `[lock]` diagnostics and the lock-rank checks.

## Why this layer must exist

The plugin runs inside the host process. After any thread panics, a `Mutex::lock().unwrap()`
permanently poisons that lock, and every later lock call panics inside the host. The
`catch_unwind` boundaries (audio callback, `window_proc`, IPC) stop a single panic from
crossing the FFI boundary, but they cannot stop poisoning. The symptom is a hung plugin UI,
which is harder to diagnose than a crash and harder for the user to recover from.

## Why recover instead of panicking again

The host is a DAW: it is better for one frame or one read to see possibly incomplete data and
keep sounding than for the whole host UI to freeze. What is recovered here is the availability
of the lock, not the correctness of the data. Real correctness is ensured by each call site
re-validating the version after taking the guard (the render path already has this check as
`PreparedVersion`).

## Why not hand-write `unwrap_or_else(|e| e.into_inner())` everywhere

That is the same thing written by hand. 661 hand-written sites would inevitably miss some and
would not show intent. With one method name, "which locks may recover from poisoning" is
visible at a glance.

## `SLOW_LOCK_WAIT`

One lock acquisition waiting this long counts as slow and leaves one `[lock]` line.

Why 50 ms: it is far above any normal critical section (the longest in this repository is in
the millisecond range). Only two situations exceed it: (1) another thread is holding the lock
while doing something slow (very likely a host call, which is a defect); (2) we ran into a
self-lock. Both need to be named in the log, rather than waiting for the host to draw the
window as "not responding".

## `SLOW_LOCK_REPORT_FLOOR`

The same site reports at most once per this interval (`[lock]` is a diagnostic, not a
per-round reading).

## `DOCUMENT_TRANSACTION`

The name of the `document.transaction` lock.

Why the constant lives in the core library: `lock_or_recover_named` requires a
`&'static str`, and call sites are spread over a dozen modules. If each wrote its own literal,
one day there would be two keys, `"document.transaction"` and `"document transaction"`, and
the `[lock]` reading would split the waits for one lock into two. "Who is waiting for which
lock" is the only question that reading exists to answer.

Why this name: it is also the writer lock after the refactor (plan section 3.1). It was
renamed rather than replaced so that a reading like
`[lock] waited ... for document.transaction at document.rs:2734` points to the same thing
before and after the refactor.

## `LockRank`

The acquisition order of the document locks (the smaller the number, the further out).

Why it exists: this repository has only one deadlock shape, two paths taking the same set of
locks in opposite order. A "lock order" written in comments relies on people remembering and
reviewers catching it, and what actually triggers in a dense 109-instance window is exactly
the two paths nobody looked at together. With the order encoded as a value, the lock wrapper
can detect at runtime "I hold an inner lock but am about to take an outer one", instead of
waiting for the next whole-machine hang.

Where the order comes from: the field notes of `DocumentSession` (`render/document.rs`):
transaction, timeline, edits, host facts (ui_tracks, ..., region_items). Only these five locks
take part in the ordering; other locks are not in this graph and keep the original API (see
`lock_or_recover`).

### `LockRank::Edits`

Why it ranks before timeline: the workspace view / snapshot (`workspace_view` /
`workspace_snapshot`) takes `edits` first and then composes the timeline inside the same
transaction; this is the real nesting order in the code. An earlier comment said
timeline then edits, but no path takes `edits` while holding timeline (that path clones the
timeline and releases the lock). The rank must reflect the actual nesting, otherwise it only
produces false alarms.

## `MutexExt::lock_or_recover`

Why `try_lock` first: most lock acquisitions do not contend. Only contention needs timing, and
a successful `try_lock` costs a single atomic compare. This fast path must stay at zero
observable cost, or hot paths would pay an extra clock read for a diagnostic. The clock is
read, and a log line written, only when we really waited.

## `MutexExt::lock_or_recover_named`

Gives the lock a stable name and declares its rank, so a hang scene can read "who is waiting
for which lock", and an out-of-order acquisition is named at the moment it happens (debug
panic / release `[lock] order violation` warning).

When it is mandatory: for locks that take part in the document lock order (see `LockRank`).
`rank` is a required parameter: when a new ordered lock is added, its place in the graph must
be decided first, otherwise it does not compile.

## `MutexExt::lock_or_recover_checked`

Takes the lock and reports whether it recovered from poisoning (`true` = the data may be
half-written).

Why this variant exists: `lock_or_recover` recovers the availability of the lock, not the
correctness of the data (see the module docs). Pure read paths can run as usual, but a path
that reads, modifies and writes back into the host (writing the editor timeline back to the
DAW) must not modify the host from a half-written state, since that would escalate a local
panic into project-level corruption. Such call sites must abandon the operation and leave a
trace when this returns `true`.

## `MutexExt::lock_or_recover_checked_ranked`

Like `lock_or_recover_checked`, but registers the lock order by `LockRank` (WP-5).

Why `checked` alone is not enough: its guard does not take part in the rank stack, so taking
an outer lock while holding it would go unnoticed. A path that reads, modifies and writes the
edit authority needs both "abandon on poison" and the order check.

## `lock_or_recover_checked` blocking path

Registration must happen before blocking (see `crate::lock_watch`): a line written after the
lock is acquired never appears in a scene where the lock is never acquired.

The blocking path must also report poisoning. `try_lock` only returns `Poisoned` when called
on an unlocked poisoned mutex; when another thread holds it, it returns `WouldBlock` first,
and the following `lock()` also returns `Err(Poisoned)`. If that branch hard-coded
`recovered` to `false`, poisoning would be swallowed silently exactly when someone happens to
contend.

The failure shape seen: `a_poisoned_editor_timeline_refuses_host_edits` always passes when
run alone and fails occasionally in a full parallel run, because in parallel that lock is
sometimes held by someone else. The consumer of this flag is "modify the host project from a
half-written state", so silently letting it through is a data risk.

## `blocking_lock`

The only implementation of blocking acquisition: `try_lock` first, and on contention register
first, then block.

Why it is factored out: `lock_or_recover` and `lock_or_recover_named` differ only by a name.
If each had its own copy, one of them would eventually forget the registration.

## `ranked_lock`

Takes a lock in lock order: first check whether this rank is >= the innermost rank currently
held, then actually take the lock.

Why the check comes before blocking: a violation is a fact about the code and has nothing to
do with contention. Reporting only after a 50 ms wait would drown "the order is written
backwards" in "this time there happened to be no contention". Checking before taking makes the
violation visible the first time the path executes. Debug builds panic (the test goes red on
the spot); release builds only log a warning, since a diagnostic must not take down the host.

## `RankedGuard`

A guard that takes part in the order check: on `Drop` it pops this thread's rank stack back
one level.

Why not return a `MutexGuard` directly: the order check needs to know the whole scope from
taking the lock to releasing the guard. `MutexGuard`'s `Drop` does not call back into our
ledger, so it is wrapped. Behaviour is equivalent to `MutexGuard` (`Deref` / `DerefMut`), and
like it, it is `!Send`.

## `ranks`

The stack of ordered locks this thread currently holds (only the five in `LockRank`).

Why a stack and not a set: the order check asks "what is the innermost one right now", which
only a stack can answer. Out-of-order release is allowed (`leave` removes the nearest entry
of the same rank, searching from the top), because Rust's drop order is not always the reverse
of the acquisition order (an explicit `drop(outer)` is one example).

## `try_lock_or_recover_ranked`

Like `try_lock_or_recover`, but checks the lock order by `LockRank`. When the lock cannot be
taken nothing is registered (nothing is held); when taken, the rank is pushed as in the
blocking version.

## `note_slow_lock`

One `[lock]` reading for "waited too long for a lock".

What the reading answers: a hang in the field looks like "the process freezes quietly with not
a word in the log". With it, the next post-mortem can read directly which line waited how long
on which thread, so "who held the lock and did something slow" turns from reading all the code
into a checkable fact.

Why here and not at every call site: `lock_or_recover` is the single entry for more than six
hundred lock sites; with the probe here, a newly written site that holds a lock across a host
call is covered automatically.

Why it carries the lock name: with only `file:line`, a call site is renamed as the source
moves, while "is this the same lock" must be answered by name: `document.rs:2734` and
`ara.rs:988` are waiting for the same `document.transaction`, which cannot be read from the
line numbers.

## `wait_verdict`

Which verdict the `[lock]` line should carry.

Why it cannot always blame "holding a lock across a host call": that sentence used to be an
unconditional suffix, and it described the normal waiting of a background thread as a defect.
What was read in the field was

    [lock] waited 57 ms ... on thread hfs-host-prepare (a critical section that spans a host call is a defect)

where that thread is the render preparation pool (see `render::preparation`), whose 57 ms wait
was just queueing and had nothing to do with host calls. A false accusation costs more than
looks: the next post-mortem follows it to look for "who holds a lock across a host call", when
the real question is "whose critical section is this long".

Where the criterion comes from: "I am on a host thread" is a per-thread fact that only the
plugin knows (the role marker in `host::thread_mark`). The core library cannot see it, so the
plugin installs a probe at startup (see `set_lock_thread_role`). With no probe installed,
every thread is treated as "not a host thread": better to blame less than to blame the wrong
party. A long critical section on a host thread is the defect itself, since it holds the
host's message pump.

## `set_lock_thread_role`

Installs the "is this a host thread" probe (the plugin calls it once at startup).

Why injection and not a dependency: the role marker lives in the plugin (`host::thread_mark`),
one layer above this module. Depending the other way would make the core library aware of the
host, while "the core library does not know the host" is the reason this layer exists.

## `thread_label`

Current thread name (`unnamed` if none). Only called on the slow path: reading the name touches
the internals of `Thread`, and this reading is only written after waiting longer than 50 ms,
so one allocation and one read are irrelevant.

## `lock_tracked`

Takes the lock and records "this thread holds it now"; taking the same lock again on the same
thread panics with names.

Why it exists: the scene of a self-lock is "the process freezes quietly with not a word in the
log", the same shape as "nothing happened", and afterwards the only way to find the nesting is
to read all the code. The probe turns it into one sentence: which line took it first and which
line took it again. This repository has stepped on it twice (`present_host_inventory` called
the reconcile inside its own `ui_tracks` scope; two ABBA cases in `bound_tests`), both times
"cannot be seen by reading the code, everything freezes when run".

Why it only keeps the books under `debug_assertions`: in release builds it is a verbatim
equivalent of `lock_or_recover`: one `lock`, one `Drop`, zero table lookups. Hot paths (the
audio callback) do not go through here anyway; they use `try_lock_or_recover`.

Cost: one extra thread-local table lookup per lock, in debug builds only. It buys "a
self-lock reports its own name".

The hold time starts after the lock is acquired: that reading answers "how long did I hold
it", not "how long did I wait", which the slow-lock probe of `lock_or_recover` answers
separately. Mixing them would make "waited 3 s" and "held 3 s" look the same in the log, while
their remedies are opposite (one means find who holds it, the other means find what I did).

## `TrackedGuard`

The guard of `lock_tracked`: apart from `Deref`, its only job is to settle the books on `Drop`.

## `TrackedGuard::drop`

Holding a lock too long is a defect: every critical section in this repository is in the
millisecond range, so exceeding the threshold can only mean "holding the lock while doing
something slow" (the worst being a host call). This reading writes who held it, for how long
and from which line straight into the log, instead of waiting for the next hang and inferring
it from reading code.

The verdict is the same as on the "waiting" line (see `wait_verdict`): holding too long is a
defect on a host thread and only latency on a background thread. The same sentence on both
kinds of thread would make the log reader guess which one is true.

## `try_lock_or_recover`

The poison-recovering version of `Mutex::try_lock`: returns `None` when another thread holds
the lock.

Why the audio thread uses it instead of `lock_or_recover`: a blocking `lock` in the audio
callback is a priority-inversion window: if a non-audio side (a diagnostic reading, say) is
preempted while holding the lock, the audio thread is suspended. In a contention window it is
better to take the existing "drop this block / skip pooling this time" counting path than to
risk suspending the callback. Poisoning is still recovered under the repository-wide policy
(mutual exclusion still holds after poisoning).
