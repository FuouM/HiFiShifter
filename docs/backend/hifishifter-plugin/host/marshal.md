# marshal.rs

Source: `backend/hifishifter-plugin/src/host/marshal.rs`

Posts work that **must run on the host thread** and waits for the result with a **bounded** wait.

## Why it exists

REAPER's `IReaperHostApplication` may only be called on its model/UI thread (see the five thread
guards in `host/reaper/mod.rs`), while editor commands run on the plugin's private GTK thread and the
session actor thread, neither of which is the host thread.

## Why a bounded wait and not blocking until done

The host thread's pump only runs when the host itself enters our code (`IPlugView::getSize` /
`canResize` / `onSize`, and the `plugin_register("timer")` tick registered with the host). When the
host is completely idle the pump may not come at all: waiting without a limit would freeze the
editor. After the timeout an error is returned, so behaviour falls back to today's failure shape,
just with one readable reason line.

## `HostThreadError`

An enum, not a string: callers use it to decide "trip the breaker or not". Only "nobody picked it
up" shows the host thread is truly unreachable, while "queue full" and "task panicked" must not stop
later calls. The repository forbids classifying errors by string substring (see
`docs/thread-model.md` section 1.3).

## `HOST_THREAD_TIMEOUT` / `host_thread_timeout`

250 ms: once the host UI thread is occupied longer than that the user already feels a stall, and
returning an error is more honest than waiting. The environment variable `HFS_HOST_WAIT_MS`
overrides it because field debugging may need both directions: widen the window (confirm "waiting a
bit longer would have worked", i.e. the host is merely slow) or narrow it (expose failures sooner to
catch who is not pumping). It follows the same discipline as `HFS_PINNED_FEED` /
`HFS_HOST_WATCHDOG`: a new reading is first switchable and tunable, defaults come later.

`parse_host_wait_ms`: non-numeric or missing falls back to the default, values are clamped to
10 ms - 5 s. The lower bound blocks the self-inflicted "set it to 0 so every host call fails at
once"; the upper bound blocks "set it to a minute", which would turn `on_host` back into an unbounded
wait, while the whole point of this wait is that it is **bounded**. Out of range is clamped without an
error: it is a debugging switch, not a configuration item, so silent degradation is safer.

## `QUEUE_CAPACITY`

Beyond it new posts are refused: better to let the caller see "busy" than to turn the host thread
into an unbounded task pool.

## `Queued`

Why a task carries its target thread: the pump has several callers (view callbacks, the host tick,
and other things in tests). Without this constraint any pump could take someone else's task and run
it on its own thread, while the whole point of the task is "must run on that one thread". The
consequence on the host side would be `queried outside its model/UI thread` again, only harder to
trace.

## `EntryKind`

- `scoped` borrows the poster's stack frame and is abandoned by the poster on timeout
  (`Abandoned`), so [`MAX_QUEUE_AGE`] eviction suffices.
- `post_owned` owns its data. The target thread is mostly the ARA model thread, whose pump **only
  runs when the host enters a model callback**; a host paused or unfocused for several minutes is
  normal. [`MAX_OWNED_QUEUE_AGE`] gives them enough lifetime.

## `MAX_QUEUE_AGE`

Why eviction is needed: after `editor::host_threads::deliver` times out and returns `Queued`, the
task **stays in the queue**; if the document never gets another model callback (document closed, host
no longer entering `endEditing`), the task (holding an `Arc` of `PlaybackEndpoint` and the like) is
neither executed nor evicted. This is a slow erosion: once [`QUEUE_CAPACITY`] is full `scoped` /
`post_owned` fail for **all** threads and the whole plugin shows "host thread queue is full". 60 s is
far longer than any legitimate wait (host tick 30 Hz, the UI pump runs with every window callback), so
staying that long can only mean the target thread will never pump again.

Why dropping is safe: when a `scoped` entry is abandoned by its poster the slot is already set to
`Abandoned`, the ticket's execution entry returns directly on `Abandoned` and never dereferences the
borrowed pointer; a plain drop does not even reach the execution entry, it only decrements a
reference count. A `post_owned` entry owns its data.

## `MAX_OWNED_QUEUE_AGE`

10 minutes. Why separate from [`MAX_QUEUE_AGE`]: the 60 s argument holds for **window threads** (their
pump runs continuously with view callbacks / ticks) but not for the **model thread**, whose pump only
runs when the host enters a model callback, which does not happen once during a few minutes of host
pause/defocus. In the global queue, a window-thread pump evicts **other** threads' entries along the
way, so 60 s would silently drop a Start/Stop the user pressed and got a "queued" receipt for:
pressing play, and 60 s later when the host resumes nothing happens. Ten minutes spans a pause without
letting dead documents' tasks occupy the queue forever (erosion stays bounded). On eviction it is
upgraded to an Error log: this is "a user intent was lost", not ordinary hygiene.

## `run_owned_job`

Why it must catch here: such tasks are mostly `PlaybackRequest` (the vendored bridge's FFI wrapper)
executed in the host thread's view callback / tick pump; a panic would pass through `pump()` and
cross the `extern "system"` boundary, which is an abort, i.e. the whole host exits. It is symmetric to
the interception in [`Ticket::run`] (the scoped path): a scoped panic has a slot the poster waits on
to write into, an owned task has none, so only an Error log line remains.

## `scoped`

Why not an ordinary `Send + 'static` task queue: all arguments of host call chains are borrows
(`&self`, `&stamp`, `&authorized`); adding `'static` would propagate along
`ExtensionOwner` -> command dispatch -> tests and change the scope from "three lines per entry" to
"the whole editor changes shape". The only guarantee actually needed is:

> While the task runs, the poster does **not** access the borrowed data at the same time.

The poster blocks until it returns (or has marked the slot abandoned), so the guarantee holds. It is
the same guarantee `std::thread::scope` gives for threads it spawns, except the executor here is not
a thread we spawn but the pump driven by host callbacks. The **only** unsafe erases the closure
pointer's lifetime into `*mut c_void`: it never outlives the poster's stack frame.

Why the abandon protocol is two-state: after a timeout, deleting the task straight from the queue is
unsafe because the host thread may be executing it **right now**. So abandoning only takes effect
under `Pending` (the task has not started and never sees the borrowed data); once the state is
`Running` the poster must keep waiting, because at that moment the host thread really is pumping and
the task will end soon.

## `wait`

Why by deadline and not "judge a timeout at one wake-up": `Condvar::wait_timeout` permits **spurious
wake-ups** and may return before the time is due. The old implementation gave up on seeing `Pending`
after waking, so a mere jitter of the host "not yet at the pump" was taken as "nobody picks up" and the
poster got `Unpicked`; the occasional failure of `scoped_times_out_when_nobody_pumps` on a 4-core
runner was exactly that (elapsed was measured below 250 ms). Now it only gives up after the deadline
really passed; an early wake-up re-judges the state and continues.

Why recheck with the monotonic clock: on Windows `Condvar` truncates the wait to milliseconds and
`WAIT_TIMEOUT` can return up to 1 ms before `remaining`; giving up on it would make `scoped` return
earlier than `HOST_THREAD_TIMEOUT` (the test asserts elapsed >= timeout and was hit occasionally on
CI). If not yet due, go back to waiting.

Why it **cannot** abandon in the `Running` branch: the task already started and it borrows the
poster's stack frame (`&self`, `&authorized`, by-value arguments). Returning now would invalidate those
references while the task still reads them: undefined behaviour, not "a failed call". To be truly
bounded the only safe premise is that **the job's own data is `Arc`**-owned (plan WP-5), which needs
ownership moved site by site. So two things are done instead of pretending to abandon: (1) record
"waited past the deadline while the task still runs" as a defect reading (it shows a slow thing **out
of our control** on the host thread; normally the host thread never blocks on locks, see
`scripts/checks/check-host-thread-locks.py`, which guarantees this `Running` is short), and (2) keep
waiting, because abandoning is the real error.

## `note_running_past_deadline`

The `scoped` deadline only covers the segment "not yet taken". Once the task is `Running` the poster
must wait for it to finish (or it would dereference invalid borrows). So all that can and should be
done is to record "the host thread has a job that does not finish". Normally it never triggers: the
host thread may only do O(1) work (see `scripts/checks/check-host-thread-locks.py` and
`check-host-callback-o1.py`); running for 250 ms or more means a path the gates missed is doing full
work on the host main thread, or waiting for a lock held by one of our own workers.

## `SlotState::Panicked`

Kept apart from `Done`: `Done` guarantees the result was written back, `Panicked` guarantees it was
not; the poster must get "the task failed", not "no result".

## `Ticket`

SAFETY of `unsafe impl Send`: `data` points at the closure in the poster's stack frame and the poster
**always blocks** until `scoped` returns, abandonment happening only before the task starts; so the
pointer is only dereferenced on the host thread and always before the poster leaves the frame.

`Ticket::run` must catch panics: the task is an arbitrary host call; a panic would pass through
`pump()` and the host's `extern "system"` entry (an abort, the whole REAPER exits), and without
catching, the poster would wait forever on a slot that is never woken.

## `post_owned`

Why this entry coexists with [`scoped`]: `scoped` borrows the caller's stack frame so it can only hold
on the premise that "the poster waits in place" (the abandon protocol exists for that). The ARA model
thread, however, is not guaranteed to return to our code within the time we are willing to wait: the
task must be able to **stay in the queue** and run when that callback arrives. Staying is only
possible if the task owns its data, i.e. is `'static`. Returns `false` = the queue is full (not
queued); callers report "host thread queue busy".

## `serialize_queue_for_tests`

A module-level function rather than a private static of the `tests` module: the tests of
`editor::host_threads` also post into the **same** process-wide queue; if each side held its own
module-local lock the two families would still trample each other in parallel (one fills the queue,
the other's `scoped` / `deliver` hits Backlog). Sharing this one lock makes every test write to the
queue mutually exclusive.

## Tests

- The queue is process-wide, so serialising is a precondition of this module's tests.
- Wait budget: parsing it as 0 would fail every host call at once, a minute would make the wait
  unbounded.
- Eviction: `deliver` timing out leaves the task in the queue; if the target thread never pumps again
  (document closed) it is neither executed nor evicted and **all** threads fail once the queue is
  full, so eviction is the only exit of that leak. The thresholds are tiered by entry point (scoped
  60 s, owned 10 minutes): a flat 60 s would silently drop playback requests queued during a host
  pause (the user pressed play, got a "queued" receipt, and nothing happens after the host resumes).
- `post_owned` refusing when the queue is full (`deliver` then returns `ModelThreadError::Failed`) was
  previously uncovered. The fill goes up to capacity from the **current depth**: a fixed 256 entries
  could hit a full queue or push parallel cases into Backlog.
