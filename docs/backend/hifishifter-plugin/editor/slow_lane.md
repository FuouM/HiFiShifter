# slow_lane.rs

Source: `backend/hifishifter-plugin/src/editor/slow_lane.rs`

An independent execution lane for long tasks: one at a time, replied per request, never
blocking the actor or the UI thread.

## What it solves

The plugin has two execution lines: the host UI thread (`WebMessageReceived`, which handles
commands needing HWND/COM inline) and the session actor (`EditorSession::run`, a single-thread
FIFO that synchronously calls `commands::dispatch`). A 31-second inference command on either
line stalls the other: an actor stall means every edit, every poll and the flush on host save
all queue up until they expire. The user sees a series of
`[ara] editor request N expired without a reply` and an unresponsive editor.

Long tasks therefore need a **third line** that satisfies two things:

1. **Blocks nobody**: the task runs on its own thread; the actor and UI thread keep serving
   other requests.
2. **Replies per request**: the result is a **return value** (benchmark result, diagnostics
   bundle path), and the frontend already has a promise waiting on every invoke. Making it
   poll a status command would force every new feature to build another state machine
   (contrast `render::link::start_export`, whose result is **state**, so polling is right).

## Iron rule: the worker never touches the UI

`BrowserState` is `Rc<RefCell<..>>`, COM interfaces belong to the host UI thread only, and
`EditorSession` state belongs to the actor only. The worker must touch **none** of the three.
All it may do is put JSON into the mpsc behind `UiSink::response`; the other end is the view's
20 ms `WM_TIMER`, which does `PostWebMessageAsJson` through `deliver()`. This is why the
concurrency needs no new thread-affinity argument: the reply path is shared with the actor.

## Why one process-wide lane

Everything on the slow lane is a process-level resource (ORT sessions, GPU device, settings
file). Two views each running a benchmark is pointless, and they would end up queueing on the
kernel's session-build lease anyway. Queueing here instead lets us tell the second caller
honestly that one is already running.

## `SLOW_CAPACITY`

In-flight limit = 4 queued + 1 running = 5.

Why so small: long tasks take minutes. Allowing 10 queued entries promises a 5-minute wait,
while the reply the caller holds would long since have timed out. It is better to say at once
"one is already running".

## `SLOW_BUSY`

Why it must be one **actionable** sentence: `classify_error` classes it as transient (worth
retrying), and this is exactly the sentence the user sees. What they need is "wait for it to
finish", not "something failed".

## `SlowTask::sink`

Why there is no second kind of sink: the difference between "slow task replies directly" and
"compute, then hand back to the actor to commit" must be written in the type. If the latter
still carried a sink, the worker would have a reply path that bypasses the commit gate, and
"exactly one reply" is the invariant that is hardest to guard with tests here.

## `SlowTask::work`

Must capture owned data only: `Value` / `String` / `PathBuf` / `Arc<DocumentSession>` are fine;
never `&EditorSession`, `Rc` or `BrowserState` (see the iron rule above). The `Send` bound
does not stop this misuse, so it is part of discipline plus code review.

## `Shared`

Why a separate struct: the worker must update "which one is running / how many are in flight",
but it cannot hold `Lane` itself (`Lane` owns the queue's sender, the worker owns the receiver;
giving the worker a sender too would mean feeding itself). Bookkeeping shared through an `Arc`
is the only clean shape.

## `Lane::new`

Why not `expect`: the first slow task may trigger lane initialisation on the host UI thread
(wndproc `WM_TIMER` -> `deliver` -> enqueue), a path with no `catch_unwind`. A panic would
cross the window-procedure boundary and take down the host process. Failure degrades to an
actionable "lane unavailable" error, which the caller of `submit` delivers through the existing
error-reply path.

## `Lane::submit`

Count before enqueue: if the worker's `fetch_sub` ran between "enqueue succeeded" and the
bookkeeping, the counter would transiently underflow and wrap (the diagnostics snapshot would
read a huge number). Adding first and sending second over-reports by at most 1 (an enqueue
failure subtracts it straight back) and never wraps.

If the worker thread has died, claiming "a task is running" would lie to the user: nobody holds
the lane and every later submit fails. It is reported as unavailable instead.

## `lane`

Why the `Result` is cached: after a spawn failure (OOM class) retrying initialisation on the
next submit would be reasonable, but `OnceLock` stores a single value, so the whole `Result` is
stored. The success path is unchanged; the failure path hands the same actionable sentence to
every later submit.

## `wait_until_idle`

Why a bounded wait and not a join: tasks take minutes and `ExitDll` must not freeze the host.
On timeout we give up: the module has been pinned by `pin_module`, so the thread safely lives
until process exit.

## `worker`

The module is pinned at the moment a task really starts: tasks take minutes, and a host
`ExitDll` -> `FreeLibrary` inside that window would leave this thread on an unloaded code page
(round 5 review, section 3).

A panic inside a long task must neither take down the host nor leave the caller without a
reply. Terminal errors carry `errorKind` (the same protocol as the actor and the view layer);
without it the frontend cannot tell "retry later" from "session ended".

## `run_task`

Tests do not run the real task: the only production slow command is the benchmark, which builds
three ONNX sessions and runs five inference rounds on each. Tests verify **routing and
replies**, and should not pay thirty seconds and a GPU for that.
