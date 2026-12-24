//! Shared host undo scheduling for a document: the GUI only touches main-thread APIs and the
//! actor defers neural synthesis until the native history block is closed.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/undo.md
use super::{HostUndoBlock, NativeHost};
use hifishifter_plugin_core::sync::MutexExt;
use std::collections::{HashMap, HashSet};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

#[derive(Default)]
struct State {
    block: Option<HostUndoBlock>,
    requests: HashSet<(String, u64)>,
    native_requests: HashSet<(String, u64)>,
    released: HashSet<String>,
    histories: HashSet<(String, u64)>,
    groups: HashMap<String, u32>,
    idle: Option<Instant>,
    starting: bool,
    closing: bool,
    /// A gesture group ended while requests were still in flight; the last request then
    /// finishes the block immediately instead of waiting for the starved heartbeat. It cannot
    /// finish unconditionally: slider drags rely on the 150 ms idle window.
    gesture_ended_pending: bool,
    /// Label to write into the host undo history when the next block opens.
    label: Option<String>,
    /// Whether the next (or already open) block must write a P_EXT anchor: REAPER creates no
    /// undo entry for pure plugin-state changes. Set only for parameter gestures.
    anchor: bool,
    /// When the current block opened (watchdog; `None` = no block).
    block_opened_at: Option<Instant>,
    /// When the current gesture group started (watchdog; `None` = no gesture).
    gesture_started_at: Option<Instant>,
}
/// Longest a gesture may hang (no writes, no requests) before the watchdog finishes it.
const UNDO_BLOCK_MAX_IDLE: Duration = Duration::from_secs(2);
/// Longest a block may stay open (including long continuous drags).
const UNDO_BLOCK_MAX: Duration = Duration::from_secs(8);

/// Whether the block must now be force-closed. A pure function so the timeout is testable.
fn block_overdue(now: Instant, opened_at: Instant, gesture_started_at: Option<Instant>) -> bool {
    now.duration_since(opened_at) >= UNDO_BLOCK_MAX
        || gesture_started_at
            .is_some_and(|started| now.duration_since(started) >= UNDO_BLOCK_MAX_IDLE)
}

#[derive(Default)]
pub(crate) struct HostUndo {
    state: Mutex<State>,
    /// Only gates automatic synthesis; it must not block parameter commands or the flush
    /// barrier, or the host's getState would wait on the actor loop.
    pub pending: AtomicBool,
    /// Weak reference to this document: after a block closes, the authority "after this step"
    /// goes into the undo journal (WP-4). Weak to avoid a cycle that leaks the document.
    document: Mutex<Option<std::sync::Weak<crate::render::document::DocumentSession>>>,
    /// Queue of just-closed blocks for the next tick to book (a queue, so two closes in one
    /// tick do not overwrite each other). Each entry carries its own `close` cursor reading.
    pending_journal: Mutex<std::collections::VecDeque<PendingJournal>>,
}

/// One host undo block waiting to be booked.
struct PendingJournal {
    /// Edit authority at close time; `None` when unobtainable (the tick snapshots it later).
    snapshot: Option<Arc<crate::state_channel::EditState>>,
    label: String,
    /// Host cursor reading after the block closed (see [`super::write::UndoBlockClose`]).
    close: Arc<super::write::UndoBlockClose>,
}
/// RAII finish of one host undo request. A missed `finish_request` would leave `pending`
/// true forever and the host undo block open; it holds `&HostUndo`, not the document.
pub(crate) struct UndoRequestGuard<'a> {
    undo: &'a HostUndo,
    view: String,
    id: u64,
}

impl<'a> UndoRequestGuard<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin(
        undo: &'a HostUndo,
        view: &str,
        id: u64,
        checkpoint: bool,
        native: bool,
        anchor: bool,
        host: &Arc<NativeHost>,
        authorized: &impl Fn() -> bool,
    ) -> Result<Self, String> {
        undo.begin_request(view, id, checkpoint, native, anchor, host, authorized)?;
        Ok(Self {
            undo,
            view: view.to_owned(),
            id,
        })
    }
}

impl Drop for UndoRequestGuard<'_> {
    fn drop(&mut self) {
        self.undo.finish_request(&self.view, self.id);
    }
}

impl HostUndo {
    /// Strong reference to this document (`None` when the weak one is dead).
    fn document(&self) -> Option<Arc<crate::render::document::DocumentSession>> {
        self.document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
    }

    /// Bind this document: the undo journal is booked through it after a block closes.
    pub(crate) fn attach(&self, document: &Arc<crate::render::document::DocumentSession>) {
        *self.document.lock_or_recover() = Some(Arc::downgrade(document));
    }

    /// Take the just-closed block for the next tick to book, snapshotting the authority now
    /// if it was unobtainable at close time (the host tick holds no document lock).
    pub(crate) fn take_pending_journal(
        &self,
    ) -> Option<(
        Arc<crate::state_channel::EditState>,
        String,
        Option<super::write::UndoReading>,
    )> {
        let mut queue = self.pending_journal.lock_or_recover();
        let front = queue.front_mut()?;
        // Block not closed yet (queued to the host thread): wait.
        let cursor = front.close.reading()?;
        if front.snapshot.is_none() {
            // Authority was unobtainable at close (tail of a locking command): snapshot now.
            let snapshot = self
                .document()
                .and_then(|document| document.snapshot_edit_state());
            front.snapshot = Some(snapshot?);
        }
        let entry = queue.pop_front()?;
        Some((entry.snapshot?, entry.label, cursor))
    }

    /// Neither the block's own cursor nor the current one is readable this tick: put it back.
    pub(crate) fn restore_pending_journal(
        &self,
        snapshot: Arc<crate::state_channel::EditState>,
        label: String,
    ) {
        self.pending_journal
            .lock_or_recover()
            .push_front(PendingJournal {
                snapshot: Some(snapshot),
                label,
                close: super::write::UndoBlockClose::closed(None),
            });
    }

    fn close_block(&self, block: HostUndoBlock) {
        // The only exit that closes a block. The flush lives in
        // `NativeHost::end_project_undo`, not here. WP-4: snapshot the authority "after this
        // step" for the undo journal now; the next edit would change it.
        if let Some(document) = self.document() {
            let label = block.label().unwrap_or_default().to_owned();
            let close = block.close_state();
            // Must be a try_lock: this may run at the tail of a command that already holds the
            // edit authority and `std::sync::Mutex` is not reentrant. `None` means the tick
            // snapshots later.
            let snapshot = document.snapshot_edit_state();
            self.pending_journal
                .lock_or_recover()
                .push_back(PendingJournal {
                    snapshot,
                    label,
                    close,
                });
        }
        drop(block);
    }

    /// Remember the label for the **next** block (the block opens at the first real write).
    pub(crate) fn set_label(&self, label: &str) {
        let mut state = self.state.lock_or_recover();
        state.label = Some(label.to_owned());
    }

    /// Mark the currently open request block as needing a P_EXT anchor. MCP
    /// calls begin_request before validation and only marks after a successful
    /// commit, so a rejected edit never creates an empty host undo entry.
    pub(crate) fn mark_active_anchor(&self) {
        let mut state = self.state.lock_or_recover();
        state.anchor = true;
        if let Some(block) = state.block.as_mut() {
            block.mark_anchor();
        }
    }

    /// Whether a block is closing right now (`Undo_EndBlock2` is triggering `getState`).
    pub(crate) fn is_closing_block(&self) -> bool {
        // Both sources are needed: `closing` is reset when the queue on the host thread
        // (`drain_undo_ends`) starts the real `Undo_EndBlock2`.
        self.state.lock_or_recover().closing || crate::host::reaper::write::undo_block_is_closing()
    }

    /// Open one gesture-group level. `anchor` means the group only changes plugin state
    /// (parameter curves), so a P_EXT anchor must be written before closing for the host to
    /// see the step.
    pub(crate) fn begin_group(&self, view: &str, anchor: bool) {
        // A new group is a new gesture: close the block lingering in the 150 ms idle window
        // first, or the two gestures merge into one host entry.
        let idle_block = {
            let mut state = self.state.lock_or_recover();
            if state.block.is_some()
                && state.groups.is_empty()
                && state.requests.is_empty()
                && !state.starting
                && !state.closing
            {
                state.idle = None;
                state.block_opened_at = None;
                state.gesture_started_at = None;
                state.anchor = false;
                state.closing = true;
                state.block.take()
            } else {
                None
            }
        };
        if let Some(block) = idle_block {
            self.close_block(block);
            let mut state = self.state.lock_or_recover();
            state.closing = false;
            self.pending
                .store(!state.histories.is_empty(), Ordering::Release);
        }
        let mut state = self.state.lock_or_recover();
        *state.groups.entry(view.into()).or_default() += 1;
        state.idle = None;
        if state.gesture_started_at.is_none() {
            state.gesture_started_at = Some(Instant::now());
        }
        if anchor {
            state.anchor = true;
            // Block already open (previous non-parameter edit in the idle window): attach the
            // anchor to it, or this gesture merges with the last and gets no entry.
            if let Some(block) = state.block.as_mut() {
                block.mark_anchor();
            }
        }
    }
    pub(crate) fn end_group(&self, view: &str) {
        {
            let mut state = self.state.lock_or_recover();
            if let Some(depth) = state.groups.get_mut(view) {
                *depth = depth.saturating_sub(1);
                if *depth == 0 {
                    state.groups.remove(view);
                }
            }
            // Gesture over: void the unused label, only at the **outermost** level (an inner
            // nested group ends first, before the outer one opened a block).
            if state.groups.is_empty() {
                state.label = None;
                state.anchor = false;
                state.gesture_started_at = None;
            }
            // Requests in flight: the block cannot close now; remember the gesture ended so
            // the last request finishes it instead of the starved heartbeat.
            state.gesture_ended_pending = state.groups.is_empty() && !state.requests.is_empty();
        }
        self.finish_if_idle(false);
    }
    /// A new checkpoint first finishes the previous non-group operation; a chunked tail with
    /// checkpoint=false stays in the same 150 ms batch.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_request(
        &self,
        view: &str,
        id: u64,
        checkpoint: bool,
        native: bool,
        anchor: bool,
        host: &Arc<NativeHost>,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        // Honour end requests queued by earlier blocks on other threads (`HostUndoBlock::drop`)
        // first, or the host merges the new edit into a still-open block.
        host.drain_undo_ends();
        if checkpoint {
            self.finish_if_idle(false);
        }
        self.state.lock_or_recover().gesture_ended_pending = false;
        let start = {
            let mut state = self.state.lock_or_recover();
            if state.starting || state.closing {
                return Err("host undo reentry while starting/closing block".into());
            }
            if state.requests.len() >= 128 || !state.requests.insert((view.into(), id)) {
                return Err("host undo request budget/identity rejected".into());
            }
            if native {
                state.native_requests.insert((view.into(), id));
            }
            state.idle = None;
            // Hard constraint: checkpoint:false means "join the open block". With no block,
            // reject instead of silently opening one (the undo boundary would be wrong).
            if !checkpoint && state.block.is_none() {
                state.requests.remove(&(view.into(), id));
                state.native_requests.remove(&(view.into(), id));
                return Err("checkpoint:false without an open undo block".into());
            }
            let start = state.block.is_none();
            if start {
                state.starting = true;
            }
            // Parameter-write commands (single-command gestures) need the anchor too.
            if anchor {
                state.anchor = true;
                if let Some(block) = state.block.as_mut() {
                    block.mark_anchor();
                }
            }
            let label = if start { state.label.take() } else { None };
            let anchor = if start {
                std::mem::take(&mut state.anchor)
            } else {
                false
            };
            (start, label, anchor)
        };
        let (start, label, anchor) = start;
        if start {
            // WP-4: capture a baseline before the block opens; "undo the first step" returns
            // to the pre-edit state and only this moment can still obtain it.
            if let Some(document) = self.document() {
                document.note_undo_block_open();
            }
            self.pending.store(true, Ordering::Release);
            let block = host.begin_project_undo(authorized, label, anchor);
            let mut state = self.state.lock_or_recover();
            state.starting = false;
            // Settle the race with `close()` here: `begin_project_undo` waits on the host
            // thread, and `close()` may finish meanwhile; storing the block then would leave
            // it open forever.
            match block {
                Ok(block) => {
                    if state.closing {
                        drop(state);
                        // Dropping the block runs `HostUndoBlock::drop`, which really ends it.
                        self.close_block(block);
                        return Err("host undo closed while a block was starting".into());
                    }
                    state.block = Some(block);
                    state.block_opened_at = Some(Instant::now());
                }
                Err(error) => {
                    state.requests.remove(&(view.into(), id));
                    state.native_requests.remove(&(view.into(), id));
                    // Block failed to open: hand the anchor flag back for the same gesture.
                    state.anchor |= anchor;
                    self.pending
                        .store(!state.histories.is_empty(), Ordering::Release);
                    if state.closing {
                        return Err("host undo closed while a block was starting".into());
                    }
                    return Err(error);
                }
            }
        }
        Ok(())
    }
    pub(crate) fn finish_request(&self, view: &str, id: u64) {
        let mut state = self.state.lock_or_recover();
        state.requests.remove(&(view.into(), id));
        state.native_requests.remove(&(view.into(), id));
        if state.requests.is_empty() {
            state.idle = Some(Instant::now() + Duration::from_millis(150));
        }
        let released = state.released.contains(view);
        if !state.requests.iter().any(|(owner, _)| owner == view) {
            state.released.remove(view);
        }
        // Gesture ended and this is the last request: finish now (see `gesture_ended_pending`).
        let close_gesture = state.gesture_ended_pending && state.requests.is_empty();
        if close_gesture {
            state.gesture_ended_pending = false;
        }
        drop(state);
        if released || close_gesture {
            self.finish_if_idle(false);
        }
    }
    /// The UI timer finishes without holding the mutex while calling the host; `pending` is
    /// only cleared after `Undo_EndBlock2` returns.
    pub(crate) fn tick(&self) {
        self.close_overdue_block();
        self.finish_if_idle(true);
    }

    /// Force-close the block when due and clear gesture groups still hanging (a group that
    /// never gets an end would make `finish_if_idle` refuse forever).
    fn close_overdue_block(&self) {
        let block = {
            let mut state = self.state.lock_or_recover();
            let Some(opened_at) = state.block_opened_at else {
                return;
            };
            if state.starting || state.closing {
                return;
            }
            if !block_overdue(Instant::now(), opened_at, state.gesture_started_at) {
                return;
            }
            state.groups.clear();
            state.gesture_started_at = None;
            state.block_opened_at = None;
            state.gesture_ended_pending = false;
            state.anchor = false;
            state.closing = state.block.is_some();
            state.block.take()
        };
        if let Some(block) = block {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "undo.block.watchdog",
                format_args!(
                    "[undo] closing an undo block that outlived its gesture (max idle {}s / max {}s); the next edits must not merge into it",
                    UNDO_BLOCK_MAX_IDLE.as_secs(),
                    UNDO_BLOCK_MAX.as_secs()
                ),
            );
            self.close_block(block);
            let mut state = self.state.lock_or_recover();
            state.closing = false;
            self.pending
                .store(!state.histories.is_empty(), Ordering::Release);
        }
    }
    /// Ctrl+Z first waits for queued writes to respond, then ends the active gesture group;
    /// returns false while requests are still in flight.
    pub(crate) fn finish_for_history(&self) -> bool {
        {
            let mut state = self.state.lock_or_recover();
            if state.starting || state.closing || !state.requests.is_empty() {
                return false;
            }
            state.groups.clear();
            state.anchor = false;
        }
        self.finish_if_idle(false);
        true
    }
    pub(crate) fn finish_if_idle(&self, wait_deadline: bool) {
        let block = {
            let mut state = self.state.lock_or_recover();
            if state.starting
                || state.closing
                || !state.requests.is_empty()
                || !state.groups.is_empty()
                || wait_deadline && state.idle.is_none_or(|deadline| deadline > Instant::now())
            {
                return;
            }
            state.idle = None;
            let block = state.block.take();
            state.closing = block.is_some();
            if block.is_some() {
                state.block_opened_at = None;
                state.gesture_started_at = None;
            }
            // Block already closed: "gesture waiting to finish" is void by itself.
            if block.is_some() {
                state.gesture_ended_pending = false;
            }
            block
        };
        if let Some(block) = block {
            self.close_block(block);
            let mut state = self.state.lock_or_recover();
            state.closing = false;
            self.pending
                .store(!state.histories.is_empty(), Ordering::Release);
        }
    }
    pub(crate) fn begin_history(&self, view: &str, id: u64) -> Result<(), String> {
        let mut state = self.state.lock_or_recover();
        if state.histories.len() >= 32 || !state.histories.insert((view.into(), id)) {
            return Err("host history request budget/identity rejected".into());
        }
        self.pending.store(true, Ordering::Release);
        Ok(())
    }
    pub(crate) fn finish_history(&self, view: &str, id: u64) {
        let mut state = self.state.lock_or_recover();
        state.histories.remove(&(view.into(), id));
        self.pending.store(
            state.block.is_some() || state.starting || state.closing || !state.histories.is_empty(),
            Ordering::Release,
        );
    }
    /// Closing the window must not leave a project-wide undo group behind; a queued parameter
    /// tail is saved by getState's actor barrier.
    pub(crate) fn release_view(&self, view: &str) {
        {
            let mut state = self.state.lock_or_recover();
            state.groups.remove(view);
            let native = state
                .native_requests
                .iter()
                .filter(|(owner, _)| owner == view)
                .cloned()
                .collect::<HashSet<_>>();
            state
                .requests
                .retain(|(owner, id)| owner != view || native.contains(&(owner.clone(), *id)));
            if !native.is_empty() {
                state.released.insert(view.into());
            }
            state.histories.retain(|(owner, _)| owner != view);
        }
        self.finish_if_idle(false);
        let state = self.state.lock_or_recover();
        self.pending.store(
            state.block.is_some() || state.starting || state.closing || !state.histories.is_empty(),
            Ordering::Release,
        );
    }
    pub(crate) fn close(&self) {
        let block = {
            let mut state = self.state.lock_or_recover();
            state.groups.clear();
            state.anchor = false;
            state.requests.clear();
            state.native_requests.clear();
            state.released.clear();
            state.histories.clear();
            state.idle = None;
            state.closing = true;
            state.block.take()
        };
        if let Some(block) = block {
            self.close_block(block);
        }
        self.pending.store(false, Ordering::Release);
        self.state.lock_or_recover().closing = false;
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod gesture_label_tests;
