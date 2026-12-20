# preparation.rs

Source: `backend/hifishifter-plugin/src/render/preparation.rs`

Bounded background preparation mailbox per renderer: at most one running and one latest
pending task; host callbacks only enqueue.

## Two layers

- **Mailbox** (per instance): `closed`, one `pending` task, one `active` cancel bit and the
  last failure reason. This is where **correctness** lives: at most one task runs, only the
  latest pending task is kept, and the old task is cancelled at once. It was not changed by the
  executor split.
- **Executor** (process-wide): N threads take mailboxes from a global ready queue and run them.

## Why the executor is shared

The old implementation used one preparation thread per instance (named `hfs-host-prepare`; the
**name itself** was a source of misunderstanding, because it is not a host thread). The instance
count is decided by the host: REAPER creates one instance per playback region, so 52 items on one
track meant 52 threads (the thread count went from 4 to 133 on insertion, measured). A thread
costs about 1 MiB of stack plus scheduler load, and nearly all of them wait on the same mailbox.
With 4 shared threads, the **concurrency bound** of 52 instances is decided by
`render::admission`, and the thread count no longer grows with the item count.

## Why sharing cannot make threads block each other

"At most one running" is a property of the **mailbox**, not of a thread: the executor sets the
`active` bit when it takes a task, so one mailbox never runs on two threads at once. Executor
threads share no mutable state (the ready queue only has short push/pop locks), so there is no
"waiting for the other's critical section".

## `State::queued`

If every `request` pushed into the queue, one mailbox could be taken by several threads at
once; but "push once" cannot simply be cleared on dequeue either, because a new `request` may
arrive between dequeue and taking the task. One "already queued" bit folds duplicate enqueues,
is cleared on dequeue, and the mailbox is queued again after a run if work is still pending.

## `Executor::retire_after`

Why reclaim: inserting 52 instances makes `ensure_started` grow the thread count from the base
size to the backlog depth (capped at `MAX_POOL_THREADS`). If the threads did not exit after the
backlog passed, the process would keep 8 preparation threads forever. The thread count should
follow the **current backlog**, not the historical peak.

Why not at once: one edit sends several notifications in a row; reclaiming immediately would
make the next one spawn again, and thread creation/destruction would become a new source of
jitter. 2 s covers the tail wave of one import.

## `Executor::desired_threads`

The thread count is a host-independent constant (`HFS_RENDER_CONCURRENCY` or half the cores,
clamped to 1..=4). It is a separate gate from the bound in `render::admission`: this one is
"how many threads", that one is "how many whole-range syntheses at once", and exceeding them has
different consequences.

## `Executor::MAX_POOL_THREADS`

Why an upper bound at all: a pool that is too small is starved by **one bad job**. Any
preparation task stuck in a host call holds a thread while the other mailboxes wait in the
queue. The measured shape was "52 instances, 4 threads, one job waiting 5 s for the host", which
delayed the preparation of the other 51 instances. The bound 8 adds threads automatically when
the backlog is deep, while the thread count still does not grow linearly with the instance count.

## `Executor::ensure_started`

Spawning is lazy: only the first `request` really spawns (an empty session starts none).
`backlog` is the expected concurrent depth of this round; the thread count is
max(base, backlog) clamped to `MAX_POOL_THREADS`, so an idle process has only the base threads.

## Inside `Executor::run`

- Waiting with the ready lock held: reclaiming a thread and enqueueing must judge "is the queue
  empty" under the same lock. Otherwise a thread that has just decided to exit while the next
  task is enqueued leaves "a task but no thread" and the pool stalls permanently.
- Only threads above the base size are reclaimed: the base pool is always kept, so an idle
  session pays no thread cost but the next request need not start from zero.
- Take the task first, then clear `queued`. In the reverse order `state()` /
  `wait_idle_until` would see "not queued and not active" in the gap, which is exactly the false
  idle they must avoid.
- A task already cancelled while queued: `cancel()` may empty `pending` while the mailbox is
  still in the ready queue; after clearing `queued`, offline waiters must be woken, otherwise
  they wait for the deadline even though the mailbox is idle.

## `PreparationQueue::waits`

"The host callback chain must never wait" is the core discipline, and its only observable
consequence is that someone called `wait_idle_until`. Without this counter the invariant could
only be proven indirectly by running and timing, and timings are never stable on CI.

## `PreparationQueue::new`

It still returns `Result`: `request` after `close()` always fails, and keeping construction in
the same `Result` shape means callers need no special case for a branch that only fails in
extreme situations.

## `PreparationQueue::new_dedicated`

Every iteration of the implementation has the dedicated-thread form: it is the rollback valve
if pooling itself misbehaves, and it serves cases that need "this mailbox never shares a thread
with others".

## `PreparationQueue::state`

Why `queued` must be counted: after pooling, `request()` first puts the task into the
executor's ready queue; before an executor thread has moved it into the mailbox, `pending` and
`active` are both empty. Reading only those two fields would show "idle": offline waits would
return early and tests would assert before the snapshot is published. Like `pending`, this bit
is evidence that "this mailbox still has work".

## `PreparationQueue::close`

- A pooled mailbox may be lying in the ready queue: wake a thread to take it (it is skipped
  because of `closed`); otherwise the whole `Arc<State>` is only reclaimed on the next request.
- How to "wait" in pooled mode: joining is impossible (threads are shared), so wait for the
  `active` bit to reach zero. The wait is bounded: a pool thread may be stuck in a host call,
  and the callers of `close` (`stop_editor` / drop) must never hang on a bad job.

## `idle_workers_retire_to_the_base_pool`

Inserting 52 instances grows the pool from the base size to the test bound; if threads did not
exit, the process would carry those stacks forever after one import. The case builds a local
executor (without touching the process-wide singleton), shrinks the reclaim window to 20 ms and
asserts that the thread count really drops back to the base.

## `n_renderers_share_a_bounded_worker_pool`

REAPER creates one instance per playback region, so 52 items on one track are 52 queues. The old
implementation used one preparation thread per queue; the measured thread count went from 4 to
133. After pooling, the thread count is **independent** of the instance count.
