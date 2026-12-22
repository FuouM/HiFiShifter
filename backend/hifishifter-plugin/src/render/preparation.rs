//! Bounded background preparation mailbox per renderer: at most one running and one latest
//! pending task; host callbacks only enqueue.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/preparation.md

use hifishifter_plugin_core::sync::MutexExt;
use std::collections::VecDeque;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
type Job = Box<dyn FnOnce(Arc<AtomicBool>) -> Result<(), String> + Send>;
#[derive(Default)]
struct Mailbox {
    closed: bool,
    pending: Option<Job>,
    active: Option<Arc<AtomicBool>>,
    error: Option<String>,
}
struct State {
    mailbox: Mutex<Mailbox>,
    wake: Condvar,
    /// Whether this mailbox is currently in the executor's ready queue (folds duplicate
    /// enqueues; cleared on dequeue, re-queued after a run if work is pending).
    queued: AtomicBool,
}

struct Executor {
    ready: Mutex<VecDeque<Arc<State>>>,
    signal: Condvar,
    threads: Mutex<usize>,
    /// Thread upper bound for this executor (production default 8; tests may raise it).
    max_threads: usize,
    closed: AtomicBool,
    /// Idle time after which threads **above the base size** are reclaimed (2 s; see the
    /// design notes).
    retire_after: std::time::Duration,
}

impl Executor {
    fn new() -> Self {
        Self {
            ready: Mutex::new(VecDeque::new()),
            signal: Condvar::new(),
            threads: Mutex::new(0),
            max_threads: Self::MAX_POOL_THREADS,
            closed: AtomicBool::new(false),
            retire_after: std::time::Duration::from_secs(2),
        }
    }

    #[cfg(test)]
    fn stop(&self) {
        self.closed.store(true, Ordering::Release);
        self.signal.notify_all();
    }

    /// The thread count is a host-independent constant (`HFS_RENDER_CONCURRENCY` or half the
    /// cores, clamped to 1..=4). It is a separate gate from the `render::admission` bound:
    /// this one limits threads, that one limits concurrent whole-range syntheses.
    fn desired_threads() -> usize {
        if let Some(value) = std::env::var("HFS_RENDER_CONCURRENCY")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
        {
            return value.clamp(1, Self::MAX_POOL_THREADS);
        }
        let cores = std::thread::available_parallelism().map_or(2, |value| value.get());
        (cores / 2).clamp(1, 4)
    }

    /// Maximum pool size: threads grow with queue depth up to this bound, so one stuck job
    /// cannot starve the pool (see the design notes).
    const MAX_POOL_THREADS: usize = 8;

    /// Spawns lazily on the first `request` (an empty session spawns none). `backlog` is the
    /// expected concurrent depth; the thread count is max(base, backlog) up to `MAX_POOL_THREADS`.
    fn ensure_started(self: &Arc<Self>, backlog: usize) {
        let desired = Self::desired_threads().max(backlog).min(self.max_threads);
        let mut started = self.threads.lock_or_recover();
        while *started < desired {
            let executor = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name("hfs-render-prepare".into())
                .spawn(move || executor.run());
            if spawned.is_err() {
                // Spawn failed: report "pool full" so `request` never claims success.
                break;
            }
            *started += 1;
        }
    }

    fn enqueue(self: &Arc<Self>, state: Arc<State>) {
        if state.queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let depth = {
            let mut ready = self.ready.lock_or_recover();
            ready.push_back(state);
            ready.len()
        };
        self.ensure_started(depth);
        self.signal.notify_one();
    }

    fn run(&self) {
        loop {
            if self.closed.load(Ordering::Acquire) {
                return;
            }
            let state = {
                let mut ready = self.ready.lock_or_recover();
                loop {
                    if self.closed.load(Ordering::Acquire) {
                        return;
                    }
                    if let Some(state) = ready.pop_front() {
                        break state;
                    }
                    // Wait with the ready lock held: reclaim and enqueue must test "queue empty"
                    // under the same lock, or a task queued right after the exit decision stalls.
                    let (next, timeout) =
                        self.signal.wait_timeout(ready, self.retire_after).unwrap();
                    ready = next;
                    if !timeout.timed_out() || !ready.is_empty() {
                        continue;
                    }
                    // Reclaim only threads above the base size; the base pool is always kept.
                    let base = Self::desired_threads();
                    let mut threads = self.threads.lock_or_recover();
                    if *threads > base {
                        *threads -= 1;
                        return;
                    }
                }
            };
            // Take the task first, then clear `queued`: the reverse order lets
            // `state()`/`wait_idle_until` see a false idle (no queued, no active) in between.
            let taken = {
                let mut mailbox = state.mailbox.lock_or_recover();
                if mailbox.closed {
                    None
                } else {
                    mailbox.pending.take().map(|job| {
                        let cancel = Arc::new(AtomicBool::new(false));
                        mailbox.active = Some(Arc::clone(&cancel));
                        (job, cancel)
                    })
                }
            };
            state.queued.store(false, Ordering::Release);
            let Some((job, cancel)) = taken else {
                // Already cancelled while queued: `cancel()` may empty `pending` while the mailbox
                // stays queued; after clearing `queued`, wake offline waiters or they wait
                // until the deadline.
                state.wake.notify_all();
                continue;
            };
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(Arc::clone(&cancel))))
                    .unwrap_or_else(|_| Err("host preparation panicked".into()));
            let requeue = {
                let mut mailbox = state.mailbox.lock_or_recover();
                mailbox.active = None;
                if !cancel.load(Ordering::Acquire) {
                    mailbox.error = result.err();
                }
                state.wake.notify_all();
                mailbox.pending.is_some() && !mailbox.closed
            };
            if requeue {
                if state.queued.swap(true, Ordering::AcqRel) {
                    continue;
                }
                self.ready.lock_or_recover().push_back(Arc::clone(&state));
                self.signal.notify_one();
            }
        }
    }
}

fn executor() -> &'static Arc<Executor> {
    static EXECUTOR: std::sync::OnceLock<Arc<Executor>> = std::sync::OnceLock::new();
    EXECUTOR.get_or_init(|| Arc::new(Executor::new()))
}

pub(crate) struct PreparationQueue {
    state: Arc<State>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    #[cfg(test)]
    waits: AtomicU64,
}

impl PreparationQueue {
    pub fn new() -> Result<Self, String> {
        Ok(Self::with_state(Arc::new(State {
            mailbox: Mutex::new(Default::default()),
            wake: Condvar::new(),
            queued: AtomicBool::new(false),
        })))
    }

    /// Dedicated-thread mode: rollback valve if pooling misbehaves, and for mailboxes that
    /// must never share a thread.
    pub fn new_dedicated() -> Result<Self, String> {
        let queue = Self::new()?;
        let run = Arc::clone(&queue.state);
        let worker = std::thread::Builder::new()
            .name("hfs-render-prepare".into())
            .spawn(move || loop {
                let (job, cancel) = {
                    let mut mailbox = run.mailbox.lock_or_recover();
                    while !mailbox.closed && mailbox.pending.is_none() {
                        mailbox = run.wake.wait(mailbox).unwrap();
                    }
                    if mailbox.closed {
                        break;
                    }
                    let cancel = Arc::new(AtomicBool::new(false));
                    mailbox.active = Some(Arc::clone(&cancel));
                    (mailbox.pending.take().unwrap(), cancel)
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    job(Arc::clone(&cancel))
                }))
                .unwrap_or_else(|_| Err("host preparation panicked".into()));
                let mut mailbox = run.mailbox.lock_or_recover();
                mailbox.active = None;
                if !cancel.load(Ordering::Acquire) {
                    mailbox.error = result.err();
                }
                run.wake.notify_all();
            })
            .map_err(|e| format!("host preparation worker: {e}"))?;
        *queue.worker.lock_or_recover() = Some(worker);
        Ok(queue)
    }

    fn with_state(state: Arc<State>) -> Self {
        Self {
            state,
            worker: Mutex::new(None),
            #[cfg(test)]
            waits: AtomicU64::new(0),
        }
    }

    /// Keeps only the latest pending task and cancels the old one at once; never runs a task
    /// or waits for computation on the host thread.
    pub fn request(&self, job: Job) -> Result<(), String> {
        let dedicated = {
            let mut mailbox = self.state.mailbox.lock_or_recover();
            if mailbox.closed {
                return Err("host preparation closed".into());
            }
            if let Some(cancel) = &mailbox.active {
                cancel.store(true, Ordering::Release);
            }
            // Worker and offline UI waiters share the Condvar with different predicates: wake
            // all, or waking only the UI leaves `pending` stranded.
            mailbox.pending = Some(job);
            self.state.wake.notify_all();
            let dedicated = self
                .worker
                .try_lock()
                .map(|slot| slot.is_some())
                .unwrap_or(true);
            dedicated
        };
        if !dedicated {
            executor().enqueue(Arc::clone(&self.state));
        }
        Ok(())
    }

    /// Reads the small mailbox only; a failure is never treated as prepared. `queued` counts
    /// as pending work: while a task sits in the ready queue, `pending`/`active` are both
    /// empty and would otherwise read as idle.
    pub fn state(&self) -> (bool, Option<String>) {
        let mailbox = self.state.mailbox.lock_or_recover();
        (
            mailbox.pending.is_some()
                || mailbox.active.is_some()
                || self.state.queued.load(Ordering::Acquire),
            mailbox.error.clone(),
        )
    }

    pub fn is_closed(&self) -> bool {
        self.state.mailbox.lock_or_recover().closed
    }

    /// After the actor checked the generation and published all PCM, an idle mailbox must not
    /// keep reporting an earlier failure.
    pub fn acknowledge_idle_success(&self) {
        let mut mailbox = self.state.mailbox.lock_or_recover();
        if mailbox.pending.is_none()
            && mailbox.active.is_none()
            && !self.state.queued.load(Ordering::Acquire)
        {
            mailbox.error = None;
        }
    }

    /// For the VST3 offline-setup UI thread only; waits on the Condvar for background work.
    /// Never call from process/setProcessing.
    pub fn wait_idle_until(&self, deadline: std::time::Instant) -> Result<(), String> {
        #[cfg(test)]
        self.waits.fetch_add(1, Ordering::Relaxed);
        let mut mailbox = self.state.mailbox.lock_or_recover();
        loop {
            if mailbox.closed {
                return Err("host preparation closed".into());
            }
            if mailbox.pending.is_none()
                && mailbox.active.is_none()
                && !self.state.queued.load(Ordering::Acquire)
            {
                return mailbox.error.clone().map_or(Ok(()), Err);
            }
            let remaining = deadline
                .checked_duration_since(std::time::Instant::now())
                .ok_or("offline preparation timed out")?;
            let (next, _) = self.state.wake.wait_timeout(mailbox, remaining).unwrap();
            mailbox = next;
        }
    }

    #[cfg(test)]
    pub(crate) fn waits(&self) -> u64 {
        self.waits.load(Ordering::Relaxed)
    }

    /// Source/model revocation cancels the current and pending tasks but keeps the worker;
    /// the next authorization can queue again.
    pub fn cancel(&self) {
        let mut mailbox = self.state.mailbox.lock_or_recover();
        mailbox.pending = None;
        if let Some(cancel) = &mailbox.active {
            cancel.store(true, Ordering::Release);
        }
    }

    /// Cancels and joins on close; never join while holding the mailbox lock, and a worker
    /// must not join itself.
    pub fn close(&self) {
        {
            let mut mailbox = self.state.mailbox.lock_or_recover();
            mailbox.closed = true;
            mailbox.pending = None;
            if let Some(cancel) = &mailbox.active {
                cancel.store(true, Ordering::Release);
            }
            self.state.wake.notify_all();
        }
        // In pooled mode the mailbox may still sit in the ready queue: wake a thread to take it
        // (it is skipped because of `closed`), or the `Arc<State>` lives until the next request.
        executor().signal.notify_all();
        if let Some(worker) = self.worker.lock_or_recover().take() {
            if worker.thread().id() != std::thread::current().id() {
                let _ = worker.join();
            }
            return;
        }
        // Pooled mode cannot join (threads are shared); wait for `active` to clear, bounded: a
        // pool thread may be stuck in a host call, and `stop_editor`/drop must not hang on it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut mailbox = self.state.mailbox.lock_or_recover();
        while mailbox.active.is_some() {
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                break;
            };
            let (next, _) = self.state.wake.wait_timeout(mailbox, remaining).unwrap();
            mailbox = next;
        }
    }
}

impl Drop for PreparationQueue {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests;
