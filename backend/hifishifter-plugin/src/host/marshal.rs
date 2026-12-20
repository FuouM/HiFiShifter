//! Posts work that must run on the host thread and waits for the result with a **bounded** wait.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/marshal.md

use hifishifter_plugin_core::sync::MutexExt;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Structured reason for a failed post. An enum, not a string: callers decide whether to trip the
/// breaker (only "nobody picked it up" means the host thread is unreachable); the repository
/// forbids substring error classification (see `docs/thread-model.md` section 1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostThreadError {
    /// Queue full: the pump has not run for a long time.
    Backlog,
    /// Deadline passed with no pickup: the host is not inside our callbacks.
    Unpicked,
    /// The task itself panicked.
    Panicked,
    /// The poster abandoned the task before it started.
    Abandoned,
}

impl HostThreadError {
    pub(crate) fn message(self) -> String {
        match self {
            HostThreadError::Backlog => format!(
                "host thread queue is full ({QUEUE_CAPACITY} pending); the host thread pump is not running"
            ),
            HostThreadError::Unpicked => format!(
                "host thread did not pick the request up within {} ms ({} still queued)",
                host_thread_timeout().as_millis(),
                pending()
            ),
            HostThreadError::Panicked => "host thread job panicked".to_owned(),
            HostThreadError::Abandoned => {
                "host thread job was abandoned before it started".to_owned()
            }
        }
    }
}

/// Default maximum wait of the poster: beyond 250 ms of host UI thread occupation the user already
/// feels a stall, and returning an error is more honest than waiting.
pub(crate) const HOST_THREAD_TIMEOUT: Duration = Duration::from_millis(250);

/// Actual limit of one `on_host` wait (`HFS_HOST_WAIT_MS` overrides, see [`parse_host_wait_ms`]).
/// Tunable for field debugging in both directions (same discipline as `HFS_PINNED_FEED` /
/// `HFS_HOST_WATCHDOG`).
pub(crate) fn host_thread_timeout() -> Duration {
    static TIMEOUT: OnceLock<Duration> = OnceLock::new();
    *TIMEOUT.get_or_init(|| {
        let raw = std::env::var("HFS_HOST_WAIT_MS").ok();
        parse_host_wait_ms(raw.as_deref())
    })
}

/// Parsing rule of `HFS_HOST_WAIT_MS`: non-numeric or missing falls back to the default, values
/// are clamped to 10 ms - 5 s (0 would fail every host call at once, a minute would make the wait
/// unbounded). Out of range is clamped silently: this is a debugging switch, not configuration.
fn parse_host_wait_ms(raw: Option<&str>) -> Duration {
    const MIN_MS: u64 = 10;
    const MAX_MS: u64 = 5_000;
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .map(|ms| Duration::from_millis(ms.clamp(MIN_MS, MAX_MS)))
        .unwrap_or(HOST_THREAD_TIMEOUT)
}

/// Queue limit. Beyond it new posts are refused: better "busy" than an unbounded task pool on the
/// host thread.
const QUEUE_CAPACITY: usize = 256;

type Job = Box<dyn FnOnce() + Send + 'static>;

/// A queued item: may run **only** on the `target` thread. Pumps have several callers, and without
/// this constraint any pump could take another's task and run it on the wrong thread (the host
/// then reports `queried outside its model/UI thread` again, harder to trace).
struct Queued {
    target: std::thread::ThreadId,
    job: Job,
    /// Enqueue time (basis of the eviction threshold).
    queued_at: Instant,
    /// Entry point ([`scoped`] / [`post_owned`]); decides the eviction threshold.
    kind: EntryKind,
    /// Poster thread name (diagnostics: the pending histogram groups by it).
    caller: &'static str,
}

thread_local! {
    /// `'static` cache of this thread's name (allocated once per thread, for `Queued::caller`).
    static THREAD_LABEL: &'static str = {
        let name = std::thread::current().name().unwrap_or("unnamed").to_owned();
        Box::leak(name.into_boxed_str()) as &'static str
    };
}

fn thread_label() -> &'static str {
    THREAD_LABEL.with(|label| *label)
}

/// Histogram of the pending queue grouped by poster thread name (`name:count,name:count`).
pub(crate) fn pending_summary() -> String {
    let pending = lock_queue();
    if pending.is_empty() {
        return "none".to_owned();
    }
    let mut counts: std::collections::BTreeMap<&'static str, usize> = Default::default();
    for entry in pending.iter() {
        *counts.entry(entry.caller).or_default() += 1;
    }
    counts
        .iter()
        .map(|(name, count)| format!("{name}:{count}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Entry point -> eviction threshold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    /// `scoped`: borrows the poster's stack frame and is abandoned on timeout (`Abandoned`);
    /// [`MAX_QUEUE_AGE`] eviction suffices.
    Scoped,
    /// `post_owned`: owns its data; target is mostly the ARA model thread, whose pump runs only when
    /// the host enters a model callback ([`MAX_OWNED_QUEUE_AGE`]).
    Owned,
}

fn queue() -> &'static Mutex<VecDeque<Queued>> {
    static QUEUE: OnceLock<Mutex<VecDeque<Queued>>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn lock_queue() -> std::sync::MutexGuard<'static, VecDeque<Queued>> {
    queue().lock_or_recover()
}

/// Takes one item **belonging to the current thread**; other threads' tasks stay in place.
fn take_one() -> Option<Job> {
    let current = std::thread::current().id();
    let mut pending = lock_queue();
    let index = pending.iter().position(|entry| entry.target == current)?;
    pending.remove(index).map(|entry| entry.job)
}

/// Maximum age of a queue entry (60 s); beyond it the target thread is judged dead and the entry
/// is evicted. Eviction is safe: abandoned `scoped` entries are never dereferenced and dropping
/// only decrements a refcount. See the design notes.
const MAX_QUEUE_AGE: Duration = Duration::from_secs(60);

/// Eviction threshold of `post_owned` entries (10 minutes). Separate from [`MAX_QUEUE_AGE`]: the
/// model thread's pump only runs when the host enters a model callback, so 60 s would silently drop
/// a Start/Stop the user pressed. Eviction is logged at Error ("a user intent was lost").
const MAX_OWNED_QUEUE_AGE: Duration = Duration::from_secs(600);

/// Evicts entries that stayed too long ([`pump`] does it each call; cost is one linear scan).
fn evict_expired() {
    let now = Instant::now();
    let mut scoped_evicted = 0_usize;
    let mut owned_evicted = 0_usize;
    let mut expired = Vec::new();
    {
        let mut pending = lock_queue();
        let mut index = 0;
        while index < pending.len() {
            let entry = &pending[index];
            let limit = match entry.kind {
                EntryKind::Scoped => MAX_QUEUE_AGE,
                EntryKind::Owned => MAX_OWNED_QUEUE_AGE,
            };
            if now.duration_since(entry.queued_at) < limit {
                index += 1;
                continue;
            }
            let entry = pending.remove(index).unwrap();
            match entry.kind {
                EntryKind::Scoped => scoped_evicted += 1,
                EntryKind::Owned => owned_evicted += 1,
            }
            expired.push(entry);
        }
    }
    drop(expired);
    if scoped_evicted > 0 {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "host.marshal.queue-evicted",
            format_args!(
                "[host] dropped {scoped_evicted} stale queued job(s) older than {} s; \
                 their target thread stopped pumping",
                MAX_QUEUE_AGE.as_secs()
            ),
        );
    }
    if owned_evicted > 0 {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Error,
            "host.marshal.owned-evicted",
            format_args!(
                "[host] dropped {owned_evicted} owned queued job(s) older than {} s; \
                 a queued transport request was lost (its target thread never picked it up)",
                MAX_OWNED_QUEUE_AGE.as_secs()
            ),
        );
    }
}

/// Logs one (rate-limited) line on refusal: target thread and current depth show "why full".
fn log_queue_rejected(target: std::thread::ThreadId, depth: usize) {
    hifishifter_kernel::log_limiter::emit_limited_key(
        log::Level::Warn,
        "host.marshal.post-rejected",
        format_args!(
            "[host] queue full ({depth} pending); rejected a post for thread {target:?} — \
             its pump is not draining"
        ),
    );
}

/// Cooperative host-thread dispatch; remaining jobs stay queued for the next tick.
pub(crate) fn pump() {
    pump_with_budget(&mut super::work_budget::WorkBudget::new(
        Duration::from_millis(2),
        32,
    ));
}

pub(crate) fn pump_with_budget(budget: &mut super::work_budget::WorkBudget) {
    thread_local! { static ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if ACTIVE.with(|active| active.replace(true)) {
        return;
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ACTIVE.with(|active| active.set(false));
        }
    }
    let _reset = Reset;
    evict_expired();
    while budget.take() {
        let Some(job) = take_one() else {
            break;
        };
        let started = Instant::now();
        run_owned_job(job);
        if started.elapsed() >= Duration::from_millis(16) {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "host.marshal.slow-job",
                format_args!(
                    "[host] slow main-thread job: {}ms; {} queued",
                    started.elapsed().as_millis(),
                    pending()
                ),
            );
        }
    }
}

/// Runs a `post_owned` task and catches its panic: a panic crossing `pump()` and the
/// `extern "system"` boundary aborts the whole host. Symmetric to [`Ticket::run`]; a `scoped`
/// panic has a slot to write to, an owned task has none, so only an Error line is left.
fn run_owned_job(job: Job) {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
    if outcome.is_err() {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Error,
            "host.marshal.owned-job-panicked",
            format_args!(
                "[host] an owned queued job panicked; the host thread survives, the request is lost"
            ),
        );
    }
}

/// How many items remain in the queue (diagnostics).
pub(crate) fn pending() -> usize {
    lock_queue().len()
}

/// Runs `job` on the host thread and blocks the **poster in place** until it finishes. Not a
/// `Send + 'static` queue because host call chains take borrowed arguments; the guarantee needed is
/// "the poster does not touch the borrowed data while the task runs", which holds because the
/// poster blocks (or marked the slot abandoned). The only `unsafe` erases the closure pointer's
/// lifetime. Abandoning is two-state: only `Pending` may be abandoned, `Running` must be awaited.
pub(crate) fn scoped<R: Send, F: FnOnce() -> R>(
    target: std::thread::ThreadId,
    job: F,
) -> Result<R, HostThreadError> {
    let slot = Arc::new(Slot {
        state: Mutex::new(SlotState::Pending),
        ready: Condvar::new(),
    });
    let mut output: Option<R> = None;
    {
        let mut context = JobContext {
            job: Some(job),
            output: &mut output,
        };
        let ticket = Ticket {
            trampoline: run_job::<R, F>,
            data: (&raw mut context).cast(),
            slot: Arc::clone(&slot),
        };
        {
            let mut pending = lock_queue();
            if pending.len() >= QUEUE_CAPACITY {
                log_queue_rejected(target, pending.len());
                return Err(HostThreadError::Backlog);
            }
            pending.push_back(Queued {
                target,
                job: Box::new(move || ticket.run()),
                queued_at: Instant::now(),
                kind: EntryKind::Scoped,
                caller: thread_label(),
            });
        }
        wait(&slot)?;
    }
    output.ok_or(HostThreadError::Abandoned)
}

/// Waits for a post to finish; abandons on timeout if it has not started. Judged by deadline, not
/// "one wake-up means timeout": `Condvar::wait_timeout` may wake spuriously.
fn wait(slot: &Slot) -> Result<(), HostThreadError> {
    let timeout = host_thread_timeout();
    let deadline = Instant::now() + timeout;
    let waited_from = Instant::now();
    let mut state = slot.state.lock_or_recover();
    loop {
        match &*state {
            SlotState::Done => return Ok(()),
            SlotState::Panicked => return Err(HostThreadError::Panicked),
            SlotState::Abandoned => return Err(HostThreadError::Abandoned),
            SlotState::Pending | SlotState::Running => {}
        }
        // Already running => must wait for it (no deadline), or the borrowed data would become
        // invalid mid-execution.
        let remaining = if matches!(&*state, SlotState::Running) {
            timeout
        } else {
            deadline.saturating_duration_since(Instant::now())
        };
        let (next, timed_out) = slot
            .ready
            .wait_timeout(state, remaining)
            .unwrap_or_else(|error| error.into_inner());
        state = next;
        if !timed_out.timed_out() {
            // Woken by notification: re-judge the state, never treat waking as timeout.
            continue;
        }
        // Recheck with the monotonic clock: on Windows `Condvar` truncates to milliseconds and
        // `WAIT_TIMEOUT` can return up to 1 ms early; not yet due => keep waiting.
        if Instant::now() < deadline {
            continue;
        }
        match &*state {
            SlotState::Done => return Ok(()),
            // Due and not started: abandoning is safe, the pump sees the state and returns at once.
            SlotState::Pending => {
                *state = SlotState::Abandoned;
                return Err(HostThreadError::Unpicked);
            }
            // Must NOT abandon: the task runs on borrowed stack data (returning would be UB).
            // Record a defect reading and keep waiting.
            SlotState::Running => {
                note_running_past_deadline(waited_from);
                continue;
            }
            SlotState::Panicked => return Err(HostThreadError::Panicked),
            SlotState::Abandoned => return Err(HostThreadError::Abandoned),
        }
    }
}

/// Defect reading for "waited past the deadline while the task already runs on the host thread".
/// Normally never triggers: host-thread work must be O(1); a 250 ms+ run means a path the gates
/// missed does full work there or waits on a lock held by our own worker.
fn note_running_past_deadline(started: Instant) {
    hifishifter_kernel::log_limiter::emit_limited_key(
        log::Level::Warn,
        "host.marshal.running-past-deadline",
        format_args!(
            "[lock] a host-thread job is still running {} ms after it was picked up; the \
             caller cannot abandon it (it borrows the caller's stack frame), so the reply is \
             late by that much — find the O(N) work on the host thread or the lock it is \
             waiting for",
            started.elapsed().as_millis()
        ),
    );
}

/// Completion slot shared by the poster and the host thread.
struct Slot {
    state: Mutex<SlotState>,
    ready: Condvar,
}

enum SlotState {
    Pending,
    Running,
    Done,
    /// The task panicked. Kept apart from `Done` (which guarantees the result was written back).
    Panicked,
    Abandoned,
}

/// A queued item: lifetime-erased closure pointer plus completion slot.
struct Ticket {
    trampoline: unsafe fn(*mut c_void),
    data: *mut c_void,
    slot: Arc<Slot>,
}

// SAFETY: `data` points at a closure in the poster's stack frame and the poster **always blocks**
// until `scoped` returns, abandoning only before the task starts, so the pointer is dereferenced
// only on the host thread and always before the poster leaves the frame.
unsafe impl Send for Ticket {}

impl Ticket {
    fn run(&self) {
        let mut state = self.slot.state.lock_or_recover();
        if !matches!(&*state, SlotState::Pending) {
            // The poster abandoned it: never touch the borrowed data again.
            return;
        }
        *state = SlotState::Running;
        drop(state);
        // SAFETY: see `unsafe impl Send for Ticket`; `data` is provided by `scoped` in the same
        // stack frame with a type matching `trampoline`.
        //
        // Must catch here: a panic would cross `pump()` and the host's `extern "system"` entry
        // (abort = the whole host exits), and the poster would wait forever on an unwoken slot.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            (self.trampoline)(self.data)
        }));
        let mut state = self.slot.state.lock_or_recover();
        *state = if outcome.is_ok() {
            SlotState::Done
        } else {
            SlotState::Panicked
        };
        self.slot.ready.notify_all();
    }
}

/// Queues a task that **owns its data** onto the target thread; **does not wait**. Alongside
/// [`scoped`] (which borrows the caller's stack and so must wait in place), because the ARA model
/// thread may not return to our code within the wait; the task must be able to stay queued, hence
/// `'static`. Returns `false` when the queue is full (callers report "host thread queue busy").
pub(crate) fn post_owned(
    target: std::thread::ThreadId,
    job: Box<dyn FnOnce() + Send + 'static>,
) -> bool {
    let mut pending = lock_queue();
    if pending.len() >= QUEUE_CAPACITY {
        log_queue_rejected(target, pending.len());
        return false;
    }
    pending.push_back(Queued {
        target,
        job,
        queued_at: Instant::now(),
        kind: EntryKind::Owned,
        caller: thread_label(),
    });
    true
}

/// Stack context of one post: the closure itself plus where the result is written back.
struct JobContext<'a, R, F> {
    job: Option<F>,
    output: &'a mut Option<R>,
}

/// Monomorphised trampoline: restores the `*mut c_void` to the concrete closure, runs it once and
/// writes the result back.
unsafe fn run_job<R, F: FnOnce() -> R>(data: *mut c_void) {
    // SAFETY: the caller guarantees `data` points at a live `JobContext<R, F>`.
    let context = unsafe { &mut *data.cast::<JobContext<'_, R, F>>() };
    if let Some(job) = context.job.take() {
        *context.output = Some(job());
    }
}

/// Drains at once and returns the number processed (tests).
#[cfg(test)]
fn drain() -> usize {
    let mut handled = 0;
    while let Some(job) = take_one() {
        // Must **run**, not drop: dropping would hand the poster "task thrown away", the opposite
        // of the behaviour under test.
        job();
        handled += 1;
    }
    handled
}

/// Test only: global serial lock of the process-wide queue. A module-level function, not a private
/// static of `tests`, because `editor::host_threads` tests post to the **same** queue; sharing one
/// lock makes every test write to it mutually exclusive.
#[cfg(test)]
pub(crate) fn serialize_queue_for_tests() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock_or_recover()
}

#[cfg(test)]
mod tests;
