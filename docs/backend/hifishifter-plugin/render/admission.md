# admission.rs

Source: `backend/hifishifter-plugin/src/render/admission.rs`

Process-wide admission for "re-render" jobs: the number of whole-range syntheses running at
the same time has an upper bound.

## Why it is needed

Concurrency is decided by the host, not by us. REAPER creates one plugin instance per
playback region, so 52 items on one track means 52 renderers, each with its own preparation
queue. The answer to "how many whole-range syntheses are running this round" is therefore the
**instance count**: 52 neural syntheses of 30 seconds starting together saturate CPU and VRAM,
and the explicit PCM quota of a single demand is multiplied by 52 as well.

`render::interleaved` and "bill by span only" already push a **single** demand down to a few
hundred KB, so admission is a **safety valve**, not the main fix. It guarantees that "N
instances awake at once" does not turn into "N whole-range syntheses running at once".

## Why `try_acquire` + bounded spin instead of a blocking semaphore

Blocking on **another thread's critical section** is forbidden for host threads (see the
module docs of `host::reentrancy`). The preparation workers are not host threads, but writing
"wait forever" into a path shared by 52 instances produces a **total-order deadlock**: every
worker waits for a worker that is itself waiting for someone else.

Current behavior: try once; if no slot is free, back off in 2 ms rounds for a while; after
the timeout, **render anyway**. Correctness (whether this segment sounds at all) always
outranks the benign "concurrency bound" metric.

## `limit`

A whole-range synthesis is second-scale work that nearly saturates one core, so 4 concurrent
jobs already use all cores of an ordinary machine. `HFS_RENDER_CONCURRENCY` overrides the
default (1..=16).

## `an_exhausted_admission_still_lets_the_render_through`

This is the one place where the mechanism could hang the product: 52 workers share one
counter, and any "wait forever" would turn the whole preparation chain into a total-order
deadlock. The test pins that `acquire` returns (timeout pass-through) when all slots are taken.
