# reentrancy.rs

Source: `backend/hifishifter-plugin/src/host/reentrancy.rs`

The **reentrancy guard** and watchdog for host calls: a thread-local depth counter that tells
callbacks they are running inside a host call, plus the timing readings around host and ARA
callbacks.

## Why it is needed

Host APIs call back into the plugin **synchronously on the same thread**: REAPER's
`UpdateItem` / `UpdateArrange` immediately trigger ARA `beginEditing` / `endEditing`. So "one
edit" is **nested** on that thread: our ARA callback runs inside a host call, and the callback
may call the host again. Without this bookkeeping a callback cannot tell that it is inside a
host call, so it takes the heavy path "prepare a full synthesis and wait for the worker".

Field consequence (2026-11-25, REAPER 7.8.5): after `File -> Import media` the main thread sat
in `endEditing` waiting on `wait_idle_until(2 s)`, and Windows logged `AppHangB1`
("stopped interacting with Windows and was closed"). That is not a crash; it is the **main
thread not pumping messages**. The upper bound (2 s) is not zero: as soon as the host waits in
a callback that must return immediately, it is already on its way to a hang.

## Why a thread-local depth counter and not a global flag

"Inside a host call" is a fact about **each thread**: when the editor command thread posts work
to the host thread, the poster itself is not inside a host call. A global flag would make the
poster think it is reentering, so it would skip waiting where it should wait, and the first
snapshot would never be sent.

## Why the guard is RAII and not a paired enter/leave

Host calls have very many failure paths (`?` everywhere). Paired calls would sooner or later
miss one `leave`, and the consequence is believing **permanently** that we are reentering: all
later preparation only queues and never executes, which looks like "edits never take effect".

## `ARA_CALLBACK_NOTE` (8 ms threshold)

An ARA callback longer than this is worth a Debug line: **we ate most of an audio block**.

Why 8 ms and not the old 1000 ms: the old threshold only catches "already hung", not "being
slowed down by us". In the field, 52 `beginEditing`/`endEditing` pairs took about 55 ms each,
3.2 s in total, and the 1 s threshold left **not one line** in those 3.2 s. A host audio block
is 512 frames at 48 kHz = 10.7 ms; 8 ms is the order of "this round we used most of a block",
and it is the first point where this reading can serve as a **performance baseline** (not only
accident evidence).

## `ARA_CALLBACK_SLOW` / `ARA_CALLBACK_STALL`

Crossing `ARA_CALLBACK_SLOW` (50 ms) escalates to Info: the host has started dropping messages
/ frames and the user can feel it. Crossing `ARA_CALLBACK_STALL` (250 ms) escalates to Warn:
Windows risks painting the window as "not responding".

## `ARA_CALLBACK_NOTE_GAP`

At least this long between Debug readings of the same callback class (self-throttle, 100 ms).

Why not the 10 s window of `emit_limited_key`: that window answers "is this callback class
slow **all the time**"; this reading must answer "what did **each** callback cost". In the
field 52 callback pairs fell within 3.2 s, and a 10 s window leaves only 1 line, which is one
reason earlier rounds could not see the fan-out. 100 ms keeps "every pair visible" (5
pairs/second) and in steady state yields at most 10 lines per class per second.

## `CALLBACK_NOTE_AT`

Time of the last Debug reading per class. It is a table and not one atomic because the
question is "which class of callback is slow"; sharing one timestamp would let `end_editing`
squeeze out the `create_playback_region` reading.

## `CALLBACK_STACK`

The stack of host callbacks currently executing, maintained by `AraCallbackGuard` enter/exit.
Why: `host marshal timeout` only wrote the waiting thread name, not what the host thread was
running; without this field a timeout cannot be attributed to a particular ARA callback or
`beginEditing`.

## `CALLBACK_TOTAL_WINDOW`

The **cumulative** time per ARA callback class over a summary window. Why it must exist: the
old readings log one line only for a **single** callback above 8/50/250 ms. When 54 instances
were created in a batch, each instance ran 30+ callbacks of 0.1-2 ms, none crossed a
threshold, yet the sum was seconds. The ledger accumulates count / total / max per callback
name into fixed buckets and emits one line every 5 s:
`[ara] callback total name=... n=... total_ms=... max_ms=...`.

## `watchdog_enabled` (`HFS_HOST_WATCHDOG=0` disables)

Why a switch: the watchdog only writes a line **after the fact** (it does not change
behaviour), but when debugging in the field "a new class of lines appeared in the log" is
itself a change that needs explaining. A one-key off switch follows the same discipline as
`HFS_PINNED_FEED`: a new reading can be turned off first and compared.

Why `OnceLock`: it is read on both the audio thread and the host thread; `getenv` happens only
once per process, after that it is one atomic read.

## `HostCallGuard`

Why the guard also registers in the stall table: `Drop` only sees "returned but slow", never
"never returns", and the latter is the kind where the host loses responsiveness. Registration
and return both live here, sharing one lifetime; writing them in two places would eventually
update only one.

`mark` is a method and not a free function because the reader always wants "this stage belongs
to **this** call". As a method, the call site must first hold the guard, which makes "writing a
marker without a guard" impossible.

Why timing only at the outermost level: the inner guards' time is already included in the
outer one; reporting at every level would turn one slow call into a dozen lines, and "slow"
is a property of the whole call chain anyway.

## `in_host_call`

The reader has exactly one direction: **yes => must not wait**. Any action that blocks on
another thread (`wait_idle_until`, `on_host`, cross-thread waits with unknown lock order) must
give way to this check.

## `on_host_thread`

Whether this thread is a host thread in **any** sense (inside a host call, or carrying a host
thread role).

Why `in_host_call` is not simply widened to this: the two answer different questions and an
existing reader depends on the exact one. `kick_peaks` (`host::reaper::media`) uses
`in_host_call()` to decide whether "we are now inside another host call", and the view tick
thread is exactly the situation it wants to reject, while an ARA model callback is not.
Merging them into one function would silently skip "build peaks after import" on the tick
thread.

Who should use this one: every entry that **waits**; they need "no waiting on this thread",
not "we are inside a host call".

## `AraCallbackGuard`

RAII guard of one ARA callback (same shape as `HostCallGuard`, separate threshold and
throttle key).

Why it is separate from host calls: the causes differ. A slow host call means the host API is
slow; a slow ARA callback means **we** did heavy work in code the host enters directly. Mixed
under one key, "are we slow or is the host slow" again needs source reading to answer.

The slot registered in the stall table follows `HostCallGuard`: ARA callbacks are the path
that lets us hold the host main thread.

On `Drop`:

- The cumulative ledger is always recorded: a single-call threshold cannot see "many small
  callbacks"; see `CALLBACK_TOTAL_WINDOW`.
- Three tiers instead of one (see the three constants): 8 ms is "we ate half an audio block",
  50 ms is the host dropping messages, 250 ms is the window being painted "not responding".
  With tiers the same line serves as a performance baseline (Debug) and as accident evidence
  (Warn), so nobody has to lower the Warn threshold just to see the baseline, which would
  trade a key that is bound to flood for a log that can no longer be read.
- Only the lowest tier self-throttles: at 50 ms and above it is an incident and every
  occurrence must be kept; 8-50 ms is baseline, and one line per 100 ms is enough to see "how
  slow this round was".
- The tier is part of the key: the three tiers answer three different questions. With a
  shared key, "dropping from slow back to note" would squeeze out the earlier reading and the
  log would keep only the least severe tier.

## `callback_note_due`

Whether the Debug reading of this callback class is due now (and record it as "just
reported"). Why judging and bookkeeping are one function: if split, any early return between
"it is due" and "recorded" leaves the timestamp unchanged, so that class becomes due **every
round** and the throttle is useless.

## Test: `in_host_call` is true inside the guard

Invariant: inside the guard `in_host_call()` is true, after leaving it is false.

## Test: panic unwinding clears the marker

Invariant: a panic unwind also clears the marker. Missing this reset would make the thread
believe **forever** that it is inside a host call: all preparation only queues, the user sees
"edits never take effect", and the log has no abnormal line. That is the whole point of RAII.
