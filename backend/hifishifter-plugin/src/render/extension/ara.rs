//! ARA document binding, region assignment and offline preparation.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/ara.md
use super::*;
use hifishifter_plugin_core::sync::{self, DOCUMENT_TRANSACTION};

/// Issuer of instance writer identities (diagnostics only; ARA and Capture share one sequence).
static NEXT_WRITER_ID: AtomicU64 = AtomicU64::new(1);

/// Outcome of one offline preparation attempt; `NotReady` names which part is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OfflineReadiness {
    Ready,
    /// Not ready; carries the missing part (log/error text only).
    NotReady(&'static str),
}

impl OfflineReadiness {
    pub(crate) fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }

    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::NotReady(reason) => reason,
        }
    }
}

/// Ownership ticket of the coalescing gate; dropping it returns the gate.
struct FlightTicket(Arc<ExtensionOwner>);

impl Drop for FlightTicket {
    fn drop(&mut self) {
        self.0.prepare_inflight.store(false, Ordering::Release);
    }
}
/// Refreshes only this instance's host geometry and registers an inventory settle (never
/// enumerates; [`crate::render::document::StructureGate`] settles once).
fn owner_refresh_self(owner: &ExtensionOwner) {
    owner.refresh_host_geometry();
    owner.mark_inventory_dirty();
}

/// Issues a one-time writer identity to this instance (see [`NEXT_WRITER_ID`]).
fn assign_writer_id(owner: &ExtensionOwner) {
    if owner.writer_id.load(Ordering::Acquire) != 0 {
        return;
    }
    let candidate = NEXT_WRITER_ID.fetch_add(1, Ordering::Relaxed);
    let _ = owner
        .writer_id
        .compare_exchange(0, candidate, Ordering::Release, Ordering::Relaxed);
}

impl ExtensionOwner {
    /// Associates the lease with the real document; revoked synchronously when it closes.
    pub fn bind_to_document(
        self: &Arc<Self>,
        document: Arc<super::document::DocumentSession>,
        generation: ApiGeneration,
        known: ExtensionRoles,
        assigned: ExtensionRoles,
        companion: Option<ara2_bridge::companion::CompanionControllerBinding<'static>>,
    ) -> Result<*const ara2_bridge::sys::ARAPlugInExtensionInstance, AraError> {
        self.startup
            .mark(crate::startup::Stage::AraBind, document.id);
        let _startup_span = crate::startup::Span::new("ara.bind", document.id, 0);
        let mut current = self.binding.lock_or_recover();
        if current.is_some() {
            // Only the same live document counts as a duplicate bind: the host may bind a new
            // project before the old document closes. `bound_once` is history and is not cleared.
            let same_live_document = self.bound_document_id.load(Ordering::Acquire) == document.id
                && !self.closed.load(Ordering::Acquire);
            if same_live_document {
                return Err(AraError::InvalidState("extension already bound"));
            }
            let previous_document = self
                .document
                .lock_or_recover()
                .as_ref()
                .and_then(std::sync::Weak::upgrade);
            let previous_id = previous_document.as_ref().map(|document| document.id);
            if let Some(previous) = previous_document {
                // The old document may still be alive: only detach this instance's lease.
                previous.detach_owner(self);
                previous.report_playback_ownership();
            }
            // All warnings in this file are rate limited (per-instance warnings multiply by
            // the instance count; the next line reports how many were suppressed).
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.writer-moved",
                format_args!(
                    "[ara] writer {} moves from document {:?} to {} (previous document {}); \
                     retiring the old extension binding",
                    self.writer_id(),
                    previous_id,
                    document.id,
                    if self.closed.load(Ordering::Acquire) {
                        "already closed"
                    } else {
                        "still alive"
                    }
                ),
            );
            self.stop_editor_for_document();
            // The old extension instance must not be dropped yet: the host may still call back.
            if let Some(old) = current.take() {
                self.retired.lock_or_recover().push(old);
            }
            self.prepare_rebind_from_previous_document();
            // Clearing is a write too: every assignment write point must advance the version.
            self.assignment_revision.fetch_add(1, Ordering::AcqRel);
            self.assignments.lock_or_recover().clear();
            self.sequences.lock_or_recover().clear();
            self.document.lock_or_recover().take();
            self.rebind_generation.fetch_add(1, Ordering::Relaxed);
            // Placement is a fact of this binding: a reused processor may have moved (track FX
            // to take FX); a stale verdict would make bypass sampling read another chain.
            if let Some(host) = self.native_host() {
                host.forget_placement();
            }
            self.closed.store(false, Ordering::Release);
        }
        let owner = Arc::downgrade(self);
        let document_id = document.id;
        let observer = Arc::new(
            move |role: ExtensionRoles, keys: &[usize], sequences: &[usize]| {
                if let Some(owner) = owner.upgrade() {
                    let document = owner
                        .document
                        .lock_or_recover()
                        .as_ref()
                        .and_then(std::sync::Weak::upgrade);
                    let Some(document) = document else {
                        return;
                    };
                    // Assignment write, revoke and final publish share this short transaction
                    // (no check-then-publish race).
                    let _transaction = document
                        .transaction
                        .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
                    let keys = keys.iter().map(|key| *key as RegionKey).collect::<Vec<_>>();
                    // Filter per key (`resolve` is all-or-nothing and the host re-sends stale
                    // keys after a split); drop only the bad ones.
                    let (next_keys, dropped): (Vec<RegionKey>, usize) = {
                        let owners = region_owners().lock_or_recover();
                        let mut kept = Vec::with_capacity(keys.len());
                        let mut dropped = 0_usize;
                        for key in keys.iter().copied() {
                            if owners.owner_of(key) == Some(document_id) {
                                kept.push(key);
                            } else {
                                dropped += 1;
                            }
                        }
                        (kept, dropped)
                    };
                    let valid = dropped == 0;
                    let count = next_keys.len();
                    let next_sequences =
                        sequences.iter().map(|key| *key as u64).collect::<Vec<_>>();
                    let changed = owner.assignments.lock_or_recover().get(&role.bits())
                        != Some(&next_keys)
                        || owner.sequences.lock_or_recover().get(&role.bits())
                            != Some(&next_sequences);
                    if changed {
                        // `scope_revision` is document-level, `assignment_revision` per instance.
                        document.scope_revision.fetch_add(1, Ordering::AcqRel);
                        owner.assignment_revision.fetch_add(1, Ordering::AcqRel);
                    }
                    owner
                        .assignments
                        .lock_or_recover()
                        .insert(role.bits(), next_keys);
                    owner.sequences.lock_or_recover().insert(
                        role.bits(),
                        sequences.iter().map(|key| *key as u64).collect(),
                    );
                    if valid {
                        // Debug and rate limited: the host re-sends the same assignment often;
                        // the `changed` branch handles invalidation.
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Debug,
                            "ara.assignment",
                            format_args!(
                                "[ara] renderer assignment role={} regions={count}",
                                role.bits()
                            ),
                        );
                    } else {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Warn,
                            "ara.assignment-dropped",
                            format_args!(
                                "[ara] renderer assignment role={} kept {count} region(s) and \
                                 dropped {dropped} unknown or cross-document key(s)",
                                role.bits()
                            ),
                        );
                    }
                    // Invalidate only when the assignment really changed: re-sent identical
                    // assignments must not mute the track and trigger a full re-render.
                    if changed {
                        owner.cancel_preparation();
                        // `invalidate_generation`, not `clear` (would silence bound instances).
                        owner
                            .snapshots
                            .iter()
                            .for_each(|snapshot| snapshot.invalidate_generation());
                    }
                    let owners = document.renderer_owners();
                    // No unlimited WARN in the per-owner loop (owners = all instances).
                    for renderer in &owners {
                        if let Err(error) = renderer.merge_pending_restore(&document) {
                            hifishifter_kernel::log_limiter::emit_limited_key(
                                log::Level::Warn,
                                "ara.instance-state-unresolved",
                                format_args!("[ara] instance state unresolved: {error}"),
                            );
                        }
                    }
                    // A first assignment may restore state and advance the shared revision;
                    // other tracks need the latest task too.
                    drop(_transaction);
                    // The assignment change is the second moment the role set may change.
                    document.report_playback_ownership();
                    // Only do this instance's own work; the rest is left to the throttled 20 ms
                    // view timer (per-instance fan-out would cost O(N^2) host enumerations).
                    owner_refresh_self(&owner);
                    document.notify_render_input_changed(RenderDirtyReason::Assignment);
                }
            },
        );
        // `EDITOR_VIEW` must be in `supported`: the ARA SDK requires every interface the host
        // requested (Cubase crashed on a NULL `editorViewInterface`).
        let supported = ExtensionRoles::PLAYBACK_RENDERER
            | ExtensionRoles::EDITOR_RENDERER
            | ExtensionRoles::EDITOR_VIEW;
        let enabled = ExtensionRoles::resolve(known, assigned, supported)?;
        let owned = ExtensionBinding::new_with_renderer_observer(
            generation, known, assigned, supported, observer,
        )?;
        let raw = owned.0.as_raw();
        document.attach(self, owned.1, companion)?;
        *self.document.lock_or_recover() = Some(Arc::downgrade(&document));
        let weak = Arc::downgrade(self);
        // Register only a weak ref for host callbacks to queue; background work forms no owner
        // cycle.
        *self.prepare_owner.lock_or_recover() = Some(weak);
        let _ = self.clock.set(document.clock.clone());
        assign_writer_id(self);
        *current = Some(owned.0);
        self.bound_document_id.store(document.id, Ordering::Release);
        // T-B0-1: the ledger's `bound` needs a writer here.
        if let Some(ledger) = document.graph_ledger() {
            ledger.note_bound();
        }
        // Mark "ever bound" (`editor_document()` then reports DOCUMENT_CLOSED) and settle the mode.
        self.bound_once.store(true, Ordering::Release);
        self.note_ara_bound();
        self.roles.store(enabled.bits(), Ordering::Release);
        self.role.store(
            if enabled.contains(ExtensionRoles::PLAYBACK_RENDERER) {
                1
            } else {
                2
            },
            Ordering::Release,
        );
        drop(current);
        // Last, so the reading sees all instances including this one's `writer_id`; the role
        // set changes at binding (here) and at assignment changes (observer).
        document.report_playback_ownership();
        // A new document starts with one sync sample (the document caches are empty after a
        // rebind); own work only, see the assignment observer.
        owner_refresh_self(self);
        document.notify_render_input_changed(RenderDirtyReason::Assignment);
        // Trigger 2 (instance bind): the archive may arrive before any owner exists; binding is
        // the first certain moment the graph exists, so retry the archive merge here.
        if let Err(error) = document.merge_archive_restore() {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.archive-merge-binding",
                format_args!("[ara] archive merge after binding failed: {error}"),
            );
        }
        // T8: graph reading (usually zero here; valuable when it stays zero); lazy, per document.
        hifishifter_kernel::log_limiter::emit_limited_lazy(
            log::Level::Debug,
            &format!("ara.graph.{}", document.id),
            || {
                format!(
                    "[ara] {} (document={})",
                    graph_summary_of(&document),
                    document.id
                )
            },
        );
        Ok(raw)
    }

    /// The document side revoked the lease; the binding is kept for the host's last legitimate
    /// remove/release callbacks.
    pub fn document_closed(&self) {
        // Not `stop_editor`: document end is not component end (a reused processor needs its
        // native adapter, see `stop_editor_for_document`).
        self.stop_editor_for_document();
        // Recompute coverage: the remaining instance takes over rendering after the playback
        // instance dies.
        let document = self
            .document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade);
        if let Some(document) = document {
            document.report_playback_ownership();
        }
        self.assignment_revision.fetch_add(1, Ordering::AcqRel);
        self.assignments.lock_or_recover().clear();
        self.sequences.lock_or_recover().clear();
        self.document.lock_or_recover().take();
        self.snapshots.iter().for_each(|snapshot| snapshot.clear());
        self.forget_published();
        // Deliberately keep `bound_once`: bound-then-closed must still say DOCUMENT_CLOSED.
    }

    /// Model thread: expands this renderer's explicit regions and editor sequences, dedups and
    /// rejects cross-document identities.
    pub fn assigned_regions(&self) -> Result<Vec<u64>, AraError> {
        let document = self
            .document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .ok_or(AraError::InvalidState("document no longer available"))?;
        let role = self.role.load(Ordering::Acquire);
        // T1: shares `assigned_scope`; no document-level derivation (inputs are per instance).
        self.assigned_scope(&document, Some(role as u32), false)
            .map(|scope| scope.keys)
            .map_err(|error| AraError::InvalidState(error.leak()))
    }

    /// Prepares the render infrastructure for Capture mode (`prepare_owner`, `preparation`).
    pub fn arm_capture_rendering(self: &Arc<Self>) {
        self.init_block_trace();
        self.ensure_preparation();
        *self.prepare_owner.lock_or_recover() = Some(Arc::downgrade(self));
        // Clock: Capture has no shared document clock, so create its own; the host position is
        // written by `observe_transport` in `audio_process_inner`.
        let _ = self
            .clock
            .set(Arc::new(super::transport::TransportClock::default()));
        // Identity is issued only once (see `NEXT_WRITER_ID`).
        assign_writer_id(self);
        // The session actor is the only producer of processed output; create it here (before any
        // `process`, host UI thread), and only with material since it starts a thread and a model.
        if self.capture.has_material() || self.pending_capture_edits.lock_or_recover().is_some() {
            if let Ok(session) = self.clone().capture_session() {
                // Let the actor load the timeline next round and queue a render (idempotent).
                session.request_reload();
            }
        }
    }

    /// Queues one render preparation: never waits (callers are host threads); the real-time path
    /// falls back to the host dry bus (`layered`) meanwhile.
    pub fn prepare(&self) {
        // B0: report the previous batch of suspicious blocks before any early exit (a Capture
        // instance without material has `renders()` false).
        self.log_click_report();
        self.log_capture_report();
        self.log_snapshot_readout();
        self.wake_prepare(RenderDirtyReason::UserEdit);
    }

    /// Marks dirty and wakes only this instance's worker (no wait, no fan-out, coalescible); see
    /// [`RenderDirtyReason`].
    pub(crate) fn mark_render_dirty(&self, reason: RenderDirtyReason) {
        if self.is_closed() || !self.renders() {
            return;
        }
        self.render_dirty.store(true, Ordering::Release);
        self.render_dirty_reason
            .store(reason.code(), Ordering::Release);
        self.wake_prepare(reason);
    }

    /// Whether this instance's render input is marked dirty.
    pub(crate) fn render_dirty(&self) -> bool {
        self.render_dirty.load(Ordering::Acquire)
    }

    /// Reason of the latest dirty mark (`0` = never).
    pub(crate) fn render_dirty_reason(&self) -> u8 {
        self.render_dirty_reason.load(Ordering::Acquire)
    }

    fn wake_prepare(&self, reason: RenderDirtyReason) {
        self.log_click_report();
        self.log_capture_report();
        self.log_snapshot_readout();
        if self.is_closed() || !self.renders() {
            return;
        }
        // Bypassed means no render: nobody consumes the result. Only the host's own fresh
        // reading counts (`fresh_host_bypass`); a stale or never-read value renders as usual.
        if self.fresh_host_bypass() == Some(crate::host::reaper::FxBypass::Bypassed) {
            return;
        }
        // Source/assignment revocation is cleaned up inside the document transaction; this only
        // queues and must not clear audio an old job just published.
        #[cfg(test)]
        self.prepare_requests.fetch_add(1, Ordering::AcqRel);
        let Some(weak) = self.prepare_owner.lock_or_recover().clone() else {
            return;
        };
        if self.is_bound() {
            let role = self.role.load(Ordering::Acquire);
            let regions = self
                .assignments
                .lock_or_recover()
                .get(&role)
                .is_some_and(|keys| !keys.is_empty());
            let sequences = self
                .sequences
                .lock_or_recover()
                .get(&role)
                .is_some_and(|keys| !keys.is_empty());
            if !regions && !sequences {
                return;
            }
        }
        // Coalesce: a job of this instance is already in flight. It re-checks `render_dirty` at
        // the end and re-queues itself (see `FlightTicket`).
        if self.prepare_inflight.swap(true, Ordering::AcqRel) {
            return;
        }
        self.note_first_snapshot_attempt();
        self.ensure_preparation();
        let Some(worker) = self.preparation() else {
            // Return the gate here: a missed return silently stops this instance forever.
            self.prepare_inflight.store(false, Ordering::Release);
            return;
        };
        let Some(owner) = weak.upgrade() else {
            self.prepare_inflight.store(false, Ordering::Release);
            return;
        };
        let ticket = FlightTicket(owner.clone());
        if let Err(error) = worker.request(Box::new(move |cancel| {
            let ticket = ticket;
            let outcome = owner.prepare_job(cancel);
            // Only `Published` / `Settled` clear the dirty bit (see `PrepareOutcome`);
            // clearing on `Deferred` / `Superseded` would cancel the only retry.
            if outcome.as_ref().is_ok_and(|outcome| outcome.clears_dirty()) {
                owner.render_dirty.store(false, Ordering::Release);
            }
            // Return the gate before re-queuing, or the re-queue sees `prepare_inflight` set.
            drop(ticket);
            owner.schedule_retry(&outcome);
            outcome.map(|_| ())
        })) {
            self.prepare_inflight.store(false, Ordering::Release);
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.prepare.queue-failed",
                format_args!(
                    "[ara] preparation unavailable ({}): {error}",
                    reason.as_str()
                ),
            );
        }
    }
    /// A round finished: decides whether and when to re-queue. The only retry entry; the 20 ms
    /// document tick (`service_render_retries`) honors the due time.
    fn schedule_retry(&self, outcome: &Result<PrepareOutcome, String>) {
        // Published: reset the backoff so the next retry starts from 8 ms.
        if outcome.as_ref().is_ok_and(|outcome| outcome.clears_dirty()) {
            self.retry_step.store(0, Ordering::Release);
            self.retry_at_ms.store(0, Ordering::Release);
        }
        if !self.render_dirty.load(Ordering::Acquire) {
            self.retry_at_ms.store(0, Ordering::Release);
            return;
        }
        let reason = match outcome {
            Ok(outcome) => outcome.as_str(),
            // Failures retry too: the causes (authorization lost, project changing, snapshot
            // budget) are transient, while not retrying would turn them into permanent silence.
            Err(_) => "failed",
        };
        super::note_render_retry(reason);
        let step = self
            .retry_step
            .fetch_add(1, Ordering::AcqRel)
            .min(crate::render::extension::PREPARE_RETRY_BACKOFF_MS.len() as u32 - 1);
        let delay = crate::render::extension::PREPARE_RETRY_BACKOFF_MS[step as usize];
        self.retry_at_ms.store(
            crate::render::extension::monotonic_ms() + delay,
            Ordering::Release,
        );
        // One line per escalation: a step that keeps growing without `[render] published` is
        // evidence of a stall; returning to 1 each time means slow, not dead.
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Debug,
            "ara.render.retry",
            (reason, step),
            || format!("[render] retry reason={reason} in {delay}ms (step={step})"),
        );
    }

    /// Is the backoff due? If so wakes this instance's worker (asked every 20 ms by the
    /// document tick). Not a spin inside `prepare_job`, which would pin the shared worker.
    pub(crate) fn retry_if_due(&self, now_ms: u64) -> bool {
        let due = self.retry_at_ms.load(Ordering::Acquire);
        if due == 0 || now_ms < due {
            return false;
        }
        self.retry_at_ms.store(0, Ordering::Release);
        if !self.render_dirty.load(Ordering::Acquire) || self.is_closed() {
            return false;
        }
        self.wake_prepare(RenderDirtyReason::Retry);
        true
    }
    /// Caller holds the document transaction; registered after a complete two-rate publish.
    /// `assignment` is the version the inputs were frozen under.
    pub(crate) fn record_prepared(
        &self,
        model: u64,
        edit: u64,
        epoch: u64,
        assignment: u64,
        keys: Vec<u64>,
    ) {
        *self.prepared.lock_or_recover() = Some(PreparedVersion {
            model,
            edit,
            epoch,
            assignment,
            keys,
        });
        // Published means this version really produced output (see `published_once`: written
        // and cleared in pairs with `prepared`).
        self.published_once.store(true, Ordering::Release);
        if let Some(queue) = self.preparation() {
            queue.acknowledge_idle_success();
        }
    }
    /// Tries offline preparation once, non-blocking (host UI thread): queues it and answers whether
    /// it is ready now.
    pub(crate) fn try_prepare_offline_once(self: &Arc<Self>) -> Result<OfflineReadiness, String> {
        if self.is_closed() {
            return Err("offline renderer closed".into());
        }
        // Same criterion as `prepare_job`: offline runs once, so "window never opened, mode not
        // settled" must not bake silence into the product.
        let needs_capture = !self.is_bound()
            && (self.capture.has_material()
                || self.pending_capture_edits.lock_or_recover().is_some());
        if needs_capture {
            // Ensure the session exists first (without a GUI, curves are in `pending_capture_edits`)
            // so they are not lost.
            if let Ok(session) = self.clone().capture_session() {
                session.request_reload();
                // Synthesis runs on the actor, not this thread: `rearm_render` only sets a flag
                // and wakes the actor.
                session.rearm_render();
            }
            if !self.capture_offline_ready()? {
                return Ok(OfflineReadiness::NotReady("capture session/curves"));
            }
        }
        if !self.renders_playback() {
            return Ok(OfflineReadiness::Ready);
        }
        // SDK offline setup runs on the UI thread; refresh real item state without a GUI (no
        // WebView timer).
        self.refresh_host_geometry();
        let document = self.editor_document()?;
        {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            if !document.is_alive() {
                return Err("offline renderer closed".into());
            }
            if !document.model_settled.load(Ordering::Acquire) {
                return Err("offline host model/PCM not ready".into());
            }
            let keys = self.assigned_regions().map_err(|e| e.to_string())?;
            let version = PreparedVersion {
                model: document.revision.load(Ordering::Acquire),
                edit: document
                    .edits
                    .lock_or_recover_ranked(sync::LockRank::Edits)
                    .revision,
                epoch: document.render_epoch.load(Ordering::Acquire),
                assignment: self.assignment_revision(),
                keys,
            };
            if self.prepared.lock_or_recover().as_ref() == Some(&version)
                && self.snapshots.iter().all(|snapshot| snapshot.is_ready())
            {
                return Ok(OfflineReadiness::Ready);
            }
        }
        // Queue once without waiting; skip if in flight (that round sees the new version).
        self.ensure_preparation();
        let worker = self
            .preparation()
            .ok_or("offline preparation worker missing")?;
        if !worker.state().0 {
            let owner = Arc::downgrade(self);
            worker.request(Box::new(move |cancel| {
                // The outcome is ignored: readiness is judged by the caller via
                // `snapshots.is_ready()`.
                owner
                    .upgrade()
                    .ok_or("renderer closed".to_owned())?
                    .prepare_job(cancel)
                    .map(|_| ())
            }))?;
        }
        Ok(OfflineReadiness::NotReady("renderer snapshots"))
    }

    /// Blocks until offline preparation is ready (or deadline / no convergence). Dedicated worker
    /// only: it sleeps, so it refuses on a host thread (`AppHangB1`, see `host::reentrancy`).
    pub(crate) fn prepare_offline_blocking(
        self: &Arc<Self>,
        deadline: std::time::Instant,
    ) -> Result<(), String> {
        // Refuse on any host thread, not only inside a `HostCallGuard` scope: view ticks and
        // ARA model callbacks are host main threads outside that scope.
        if crate::host::on_host_thread() {
            return Err(
                "offline preparation must not block a host callback; it belongs on a worker".into(),
            );
        }
        let needs_capture = !self.is_bound()
            && (self.capture.has_material()
                || self.pending_capture_edits.lock_or_recover().is_some());
        if needs_capture {
            // Ensure the session exists first (see `try_prepare_offline_once`);
            // `capture_session` hands pending edits to the actor and requests a load.
            if let Ok(session) = self.clone().capture_session() {
                session.request_reload();
            }
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            loop {
                self.capture_prepare_job_offline(cancel.clone())?;
                if self.capture_offline_ready()? {
                    return Ok(());
                }
                if std::time::Instant::now() >= deadline {
                    return Err(
                        "offline preparation timed out waiting for the capture session/curves"
                            .into(),
                    );
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        if !self.renders_playback() {
            return Ok(());
        }
        // SDK offline setup runs on the UI thread; refresh item state without a GUI.
        self.refresh_host_geometry();
        let document = self.editor_document()?;
        // Attempt cap: a preparation that returns successfully yet never converges would spin
        // to the deadline. Two queued attempts without a match cannot converge; fail early.
        let mut attempts = 0usize;
        loop {
            {
                let _transaction = document
                    .transaction
                    .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
                if self.is_closed() || !document.is_alive() {
                    return Err("offline renderer closed".into());
                }
                if !document.model_settled.load(Ordering::Acquire) {
                    return Err("offline host model/PCM not ready".into());
                }
                let keys = self.assigned_regions().map_err(|e| e.to_string())?;
                let version = PreparedVersion {
                    model: document.revision.load(Ordering::Acquire),
                    edit: document
                        .edits
                        .lock_or_recover_ranked(sync::LockRank::Edits)
                        .revision,
                    epoch: document.render_epoch.load(Ordering::Acquire),
                    assignment: self.assignment_revision(),
                    keys,
                };
                if self.prepared.lock_or_recover().as_ref() == Some(&version)
                    && self.snapshots.iter().all(|snapshot| snapshot.is_ready())
                {
                    return Ok(());
                }
            }
            if std::time::Instant::now() >= deadline {
                return Err("offline preparation timed out".into());
            }
            self.ensure_preparation();
            let worker = self
                .preparation()
                .ok_or("offline preparation worker missing")?;
            if !worker.state().0 {
                attempts += 1;
                if attempts > 2 {
                    return Err(
                        "offline preparation did not converge; the current edit cannot be \
                         rendered (host model/PCM or region assignment keeps changing)"
                            .into(),
                    );
                }
                let owner = Arc::downgrade(self);
                worker.request(Box::new(move |cancel| {
                    // The offline path ignores the outcome; the version comparison answers.
                    owner
                        .upgrade()
                        .ok_or("renderer closed".to_owned())?
                        .prepare_job(cancel)
                        .map(|_| ())
                }))?;
            }
            worker.wait_idle_until(deadline)?;
        }
    }
    /// Notes one "first snapshot grab": readings and rate limiting only, never queues
    /// (`wake_prepare` is the single queue exit).
    fn note_first_snapshot_attempt(&self) {
        if !self.is_bound() {
            return;
        }
        // Native extension only: hosts that render ahead (REAPER's ARA renderer prefetches)
        // need content before the first block; others keep the previous behavior.
        if self.native_host().is_none() {
            return;
        }
        // Success resets the gate so the next loss starts from the shortest interval.
        if self.snapshots.iter().all(|snapshot| snapshot.is_ready()) {
            self.first_snapshot_gate.lock_or_recover().satisfied();
            return;
        }
        // No source PCM yet: `prepare_job` would fail with `MissingSource`; do not count this
        // tick or advance the backoff.
        if !self.has_pending_render_sources() {
            return;
        }
        if !self
            .first_snapshot_gate
            .lock_or_recover()
            .allow(std::time::Instant::now())
        {
            return;
        }
        // Report the real failure cause of the previous job: it is the only field clue when
        // the first block has no content.
        if let Some(error) = self.preparation().and_then(|worker| worker.state().1) {
            Self::note_first_snapshot_miss(&format!("worker_error: {error}"));
        }
    }

    /// The "first snapshot missed" line; must use a rate-limit key or every tick repeats it.
    fn note_first_snapshot_miss(reason: &str) {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Debug,
            "ara.first-snapshot.missed",
            format_args!(
                "[ara] the first snapshot is not ready yet ({reason}); the background worker keeps going and the realtime path falls back to the host bus until it is"
            ),
        );
    }
    /// Whether at least one assigned region already has its source PCM. The three tables are
    /// locked separately in the order of `ara_render_input` (regions, sources, edit_sources).
    pub(crate) fn has_pending_render_sources(&self) -> bool {
        let Ok(keys) = self.assigned_regions() else {
            return false;
        };
        let Ok(document) = self.editor_document() else {
            return false;
        };
        let ids: Vec<String> = {
            let regions = document.regions.lock_or_recover();
            keys.iter()
                .filter_map(|key| {
                    regions
                        .get(key)
                        .map(|region| region.audio_source_persistent_id.clone())
                })
                .collect()
        };
        if ids.is_empty() {
            return false;
        }
        let live = {
            let sources = document.sources.lock_or_recover();
            ids.iter().any(|id| sources.contains_key(id))
        };
        if live {
            return true;
        }
        let edits = document.edit_sources.lock_or_recover();
        ids.iter().any(|id| edits.contains_key(id))
    }

    /// Skips this round with a `deferred` reading: the single exit for early returns, each of which
    /// must state its reason (pinned by `check-render-outcome.py`).
    fn defer_round(&self, reason: &'static str) -> Result<PrepareOutcome, String> {
        super::note_render_deferred(reason);
        // WP-7: only the same reason accumulates; a new reason is a different blockage.
        let streak = {
            let mut last = self.defer_reason.lock_or_recover();
            if *last == Some(reason) {
                self.defer_streak.fetch_add(1, Ordering::AcqRel) + 1
            } else {
                *last = Some(reason);
                self.defer_streak.store(1, Ordering::Release);
                1
            }
        };
        let bucket = streak.next_power_of_two();
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Debug,
            "ara.render.deferred",
            (reason, bucket),
            || format!("[render] deferred reason={reason} streak={streak}"),
        );
        // Repeating the same reason past N times must be visible at warning level, otherwise a
        // true stall looks like a slow render; trigger on powers of two.
        const STUCK_WARN_AFTER: u32 = 8;
        if streak >= STUCK_WARN_AFTER && streak.is_power_of_two() {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.render.deferred.stuck",
                format_args!(
                    "[render] deferred reason={reason} streak={streak}: the same round keeps being rescheduled without settling"
                ),
            );
        }
        Ok(PrepareOutcome::Deferred(reason))
    }

    /// The round is done with no new output (WP-7): a terminal state that clears dirty and resets
    /// the backoff (`Deferred` would reschedule an unchanged world forever).
    fn settle_round(
        &self,
        reason: &'static str,
        model: u64,
        edit: u64,
        epoch: u64,
    ) -> Result<PrepareOutcome, String> {
        self.note_round_clean();
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Info,
            "ara.render.settled",
            (reason, model, edit, epoch),
            || {
                format!(
                    "[render] settled reason={reason} version=model:{model} edit:{edit} epoch:{epoch}"
                )
            },
        );
        Ok(PrepareOutcome::Settled(reason))
    }

    /// The round really completed (published / up to date): resets the "consecutive deferral"
    /// streak so a later `streak=1` means "just started deferring again".
    fn note_round_clean(&self) {
        self.defer_streak.store(0, Ordering::Release);
        *self.defer_reason.lock_or_recover() = None;
    }

    /// Background freeze/compute/publish in three phases; revocation marks and all versions are
    /// re-verified inside the short publish transaction.
    pub(super) fn prepare_job(
        &self,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<PrepareOutcome, String> {
        // Round start: the only source of `[render] published ... ms=` (wall clock from decision
        // to publish, including synthesis and transaction waits).
        let round_started = std::time::Instant::now();
        // Refresh own geometry before taking the transaction (real host calls inside; its budget is
        // P99 <= 5 ms), see `refresh_if_generation_changed`.
        self.refresh_if_generation_changed();
        // Capture mode has no ARA document: branch before fetching it, on "unbound plus material"
        // (not `mode()`, which needs the WebView timer), as `renders()` does.
        if !self.is_bound() && self.capture.has_material() {
            // Capture has no model settle; its own chain handles "material not here yet".
            return self
                .capture_prepare_job(cancel)
                .map(|()| PrepareOutcome::Published);
        }
        let Some(document) = self
            .document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
        else {
            return Err("document closed".into());
        };
        let (model, edit, epoch, assignment, keys, version, input) = {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            if !document.model_settled.load(Ordering::Acquire) {
                // `model_settled` is only set by `prepare_renderers` (can exit early); register a
                // pending flag so the 20 ms tick retries it (WP-6).
                document.note_model_settle_pending();
                return self.defer_round("model-not-settled");
            }
            let edits = document
                .edits
                .lock_or_recover_ranked(sync::LockRank::Edits)
                .clone();
            let (keys, input) = self.ara_render_input(&document, &edits, edits.revision > 0)?;
            // Read the assignment before `ara_render_input`: it describes which assignment
            // version the input was frozen under.
            let assignment = self.assignment_revision();
            // The actor may already have published this generation; a same-version re-queue must
            // not compete for budget or leave a fake failure state.
            let version = PreparedVersion {
                model: document.revision.load(Ordering::Acquire),
                edit: edits.revision,
                epoch: document.render_epoch.load(Ordering::Acquire),
                assignment,
                keys: keys.clone(),
            };
            // WP-15: one line answering "why render again": the five version components,
            // render or skip, and which component changed the version.
            let previous = self.prepared.lock_or_recover().clone();
            // The previous decision, not the previous publish (see `last_decision`): the same
            // version deciding again is a retry, not new content.
            let deciding = {
                let previous_decision = self.last_decision.lock_or_recover().clone();
                let label = previous_decision.as_ref().map_or("first", |decision| {
                    if decision == &version {
                        "retry"
                    } else {
                        PreparedVersion::deciding_component(decision, &version)
                    }
                });
                *self.last_decision.lock_or_recover() = Some(version.clone());
                label
            };
            // `published` = this version was published and its output is still there;
            // `snapshots_ready` = both output-rate pointers are non-null (see `published_once`).
            let published =
                previous.as_ref() == Some(&version) && self.published_once.load(Ordering::Acquire);
            let snapshots_ready = self.snapshots.iter().all(|snapshot| snapshot.is_ready());
            let render_now = !published || !snapshots_ready;
            // Edge-triggered on the verdict flip: `deciding` vs the previous decision (retries),
            // `since_publish` vs the published version ("why render again").
            let since_publish = previous.as_ref().map_or("never", |published| {
                if published == &version {
                    "same"
                } else {
                    PreparedVersion::deciding_component(published, &version)
                }
            });
            hifishifter_kernel::log_limiter::emit_on_change(
                log::Level::Debug,
                "ara.render.version",
                render_now,
                || {
                    format!(
                        "[render] version model={} edit={} epoch={} assignment={} keys={} -> {} \
                         (deciding={deciding} since_publish={since_publish} \
                         published={} snapshots_ready={})",
                        version.model,
                        version.edit,
                        version.epoch,
                        version.assignment,
                        version.keys.len(),
                        if render_now { "render" } else { "skip" },
                        self.published_once.load(Ordering::Acquire),
                        snapshots_ready,
                    )
                },
            );
            if !render_now {
                // Normal path, not a deferral: this version is already published and its output
                // is in place. Reset the streak so it is not inherited later.
                self.note_round_clean();
                return Ok(PrepareOutcome::Published);
            }
            (
                document.revision.load(Ordering::Acquire),
                edits.revision,
                document.render_epoch.load(Ordering::Acquire),
                assignment,
                keys,
                version,
                input,
            )
        };
        // I8: the same version rendered repeatedly is self-excitation: stop (return success so the
        // retry spin is cut). Rounds with missing sources skip the gate.
        let now = std::time::Instant::now();
        let verdict = if input.has_unpublished_sources() {
            crate::render::extension::RepeatVerdict::Proceed
        } else {
            self.repeat_gate.lock_or_recover().observe(&version, now)
        };
        if let crate::render::extension::RepeatVerdict::Suppress { count, elapsed } = verdict {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.render.repeat-gate",
                format_args!(
                    "[render] the same prepared version rendered {count} times in {} ms without a \
                     user edit (deciding component: pitch-key); further rounds are suppressed until \
                     something really changes",
                    elapsed.as_millis()
                ),
            );
            return self.settle_round("repeat-suppressed", model, edit, epoch);
        }
        if let Some(timeline) = input.timeline.as_ref() {
            self.midi_preview.store(std::sync::Arc::new(
                hifishifter_kernel::midi_preview::MidiPreviewSchedule::from_timeline(timeline),
            ));
            // Degenerate clips (empty source window, I9 degradation) render silence by design;
            // report them so "a section has no sound" is not mistaken for a render failure.
            let degenerate = timeline
                .clips
                .iter()
                .filter(|clip| {
                    clip.source_path.is_some()
                        && (clip.source_end_sec - clip.source_start_sec).abs() <= 1e-9
                })
                .count();
            if degenerate > 0 {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Debug,
                    "ara.render.degenerate-region",
                    format_args!(
                        "[ara] {degenerate} clip(s) in this round have an empty source window; \
                         they render silence by design (the region lies outside its source)"
                    ),
                );
            }
        }
        for publisher in &self.snapshots {
            publisher.collect_retired();
        }
        // Admission: concurrent full-length syntheses are bounded; without a slot it yields briefly
        // and renders anyway (see `render::admission`).
        let admitted = crate::render::admission::global_admission().acquire();
        if !admitted.admitted() {
            // A timed-out pass must leave a trace: it is the only evidence the bound failed.
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.render.admission-overflow",
                format_args!(
                    "[ara] the render admission ceiling was exhausted for 2 s; this round renders anyway (ceiling={})",
                    crate::render::admission::global_admission().ceiling()
                ),
            );
        }
        // Borrow the document-level interleaved view (see `render::interleaved`): one copy of a
        // source per process, no extra budget.
        let rendered =
            input.render_with_progress_and_cache(cancel.clone(), None, Some(&document.interleaved));
        // Return the slot right after rendering; publishing and logging do not need it.
        drop(admitted);
        let snapshots = match rendered? {
            crate::render::input::RenderOutcome::Snapshots(snapshots) => snapshots,
            crate::render::input::RenderOutcome::Nothing => {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Debug,
                    "ara.prepare.empty-round",
                    format_args!(
                        "[ara] this round has no renderable clip; the published snapshot is kept"
                    ),
                );
                return self.settle_round("nothing-to-render", model, edit, epoch);
            }
            crate::render::input::RenderOutcome::Silence => {
                // Expected silence (MIDI only / no audio): publish nothing, keep the previous
                // snapshot; differs from `Nothing` only in meaning (not "still waiting").
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Debug,
                    "ara.prepare.silence",
                    format_args!("[ara] timeline has no audio content; silence is expected"),
                );
                return self.settle_round("silence-expected", model, edit, epoch);
            }
        };
        Self::log_snapshot_integrity(&snapshots, input.timeline.as_ref(), &input.sources);
        // Re-queueing must happen after leaving the lock: `prepare()` takes several locks, and
        // calling it under `document.transaction` would create a hidden lock order.
        let superseded = {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            if cancel.load(Ordering::Acquire) || !document.model_settled.load(Ordering::Acquire) {
                // A finished snapshot is dropped here (stale content must not be published) but
                // the dirty bit must stay, or nobody redoes the work.
                return self.defer_round("cancelled-or-unsettled");
            }
            if document.revision.load(Ordering::Acquire) != model
                || document
                    .edits
                    .lock_or_recover_ranked(sync::LockRank::Edits)
                    .revision
                    != edit
                || document.render_epoch.load(Ordering::Acquire) != epoch
                || self.assignment_revision() != assignment
                || self.assigned_regions().map_err(|e| e.to_string())? != keys
            {
                // Accepting new parameters across tracks may not bring a model callback; discard
                // and re-queue the latest job instead of staying empty with a fake idle.
                true
            } else {
                // An empty assignment is not "content became silent": publish an empty snapshot
                // only if the document has no region either, else keep the audible one.
                if keys.is_empty() && !document.regions.lock_or_recover().is_empty() {
                    hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Debug,
                "ara.prepare.empty-assignment",
                format_args!("[ara] no region is assigned to this renderer right now; the published snapshot is kept instead of replacing it with an empty one"),
            );
                    return self.defer_round("empty-assignment");
                }
                if !self
                    .snapshots
                    .iter()
                    .zip(&snapshots)
                    .all(|(p, s)| p.has_capacity(s))
                {
                    return Err("retired snapshot budget exhausted".into());
                }
                for (publisher, snapshot) in self.snapshots.iter().zip(snapshots) {
                    publisher
                        .publish_shared(snapshot)
                        .map_err(|e| format!("snapshot publish failed: {e:?}"))?;
                }
                self.record_prepared(model, edit, epoch, assignment, keys.clone());
                // Published: reset the first-snapshot gate (the reading is edge-triggered).
                self.first_snapshot_gate.lock_or_recover().satisfied();
                self.note_round_clean();
                hifishifter_kernel::log_limiter::emit_on_change(
                    log::Level::Info,
                    "ara.render.published",
                    (model, edit, epoch),
                    || {
                        format!(
                            "[render] published version=model:{model} edit:{edit} epoch:{epoch} \
                             keys:{} ms={}",
                            keys.len(),
                            round_started.elapsed().as_millis()
                        )
                    },
                );
                false
            }
        };
        if superseded {
            // Superseded during rendering: keep the dirty bit and re-queue after 8 ms (this
            // class once never retried, the commonest cause of "curve drawn, no sound").
            return Ok(PrepareOutcome::Superseded);
        }
        self.note_round_clean();
        Ok(PrepareOutcome::Published)
    }

    /// Scans the snapshot before publishing for short holes (2-250 ms with signal within 100 ms on
    /// both sides), direct evidence of "stuttering".
    fn log_snapshot_integrity(
        snapshots: &[std::sync::Arc<crate::render::snapshot::PlaybackSnapshot>],
        timeline: Option<&hifishifter_kernel::state::TimelineState>,
        sources: &std::collections::HashMap<
            String,
            std::sync::Arc<crate::render::source::SourcePcm>,
        >,
    ) {
        let Some(snapshot) = snapshots.first() else {
            return;
        };
        if snapshot.left.is_empty() || snapshot.sample_rate == 0 {
            return;
        }
        let rate = f64::from(snapshot.sample_rate);
        let frames = snapshot.left.len();
        let level = |index: usize| -> f32 {
            let left = snapshot.left[index].abs();
            let right = snapshot.right.get(index).copied().unwrap_or(0.0).abs();
            left.max(right)
        };
        let has_signal = |lo: usize, hi: usize| -> bool {
            let hi = hi.min(frames);
            lo < hi && (lo..hi).any(|index| level(index) >= SNAPSHOT_HOLE_SIGNAL)
        };
        let mut silent_frames = 0usize;
        let mut places: Vec<f64> = Vec::new();
        // Holes are classified as in-source or mixdown-introduced (opposite remedies); the
        // criterion needs the source PCM, which only lives at this layer.
        let mut from_source = 0usize;
        let mut introduced = 0usize;
        // `is_finite && <= floor` rather than the negation of `> floor`: comparisons with NaN
        // are false both ways, and a non-finite sample would stall the inner loop forever.
        let is_silent = |index: usize| -> bool {
            let value = level(index);
            value.is_finite() && value <= SNAPSHOT_HOLE_FLOOR
        };
        let mut index = 0usize;
        while index < frames {
            if !is_silent(index) {
                index += 1;
                continue;
            }
            let start = index;
            while index < frames && is_silent(index) {
                index += 1;
            }
            let len = index - start;
            if !(SNAPSHOT_HOLE_MIN_FRAMES..=SNAPSHOT_HOLE_MAX_FRAMES).contains(&len) {
                continue;
            }
            let before = start.saturating_sub(SNAPSHOT_HOLE_LOOKAROUND);
            if !has_signal(before, start) || !has_signal(index, index + SNAPSHOT_HOLE_LOOKAROUND) {
                continue;
            }
            silent_frames += len;
            let at_sec = (snapshot.origin_sample + start as i64) as f64 / rate;
            if places.len() < 8 {
                places.push(at_sec);
            }
            if source_is_silent_across(timeline, sources, at_sec, len as f64 / rate) {
                from_source += 1;
            } else {
                introduced += 1;
            }
        }
        if introduced > 0 {
            // Only mixdown-introduced holes are defects (the source had signal we wrote as zero).
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.snapshot.integrity",
                format_args!(
                    "[ara] the published snapshot has {introduced} short silent run(s) that are NOT in the source material ({silent_frames} frames total); first at {places:?}s — the mixdown introduced them, not the source",
                ),
            );
        } else if from_source > 0 {
            // Info, not a warning: the holes are in the source too; edge-triggered, and not through
            // the rate limiter (which only passes Warn/Error).
            hifishifter_kernel::log_limiter::emit_on_change(
                log::Level::Info,
                "ara.snapshot.integrity.source-silent",
                (from_source, silent_frames),
                || {
                    format!(
                        "[ara] snapshot integrity: {from_source} short silent run(s) inside signal are also silent in the source material ({silent_frames} frames total); first at {places:?}s — nothing was introduced by the mixdown",
                    )
                },
            );
        } else {
            // Trace: the negative reading of every snapshot carries no information and needs no
            // dedup, only a static level.
            log::trace!(
                "[ara] snapshot integrity: no short silent run inside signal ({} frames @ {} Hz, origin={})",
                frames,
                snapshot.sample_rate,
                snapshot.origin_sample
            );
        }
    }
}

/// Whether this short silence is also silent in the source material (>= 95% zero frames after
/// mapping project time back). An unknown source answers "not silent" (the warning branch).
fn source_is_silent_across(
    timeline: Option<&hifishifter_kernel::state::TimelineState>,
    sources: &std::collections::HashMap<String, std::sync::Arc<crate::render::source::SourcePcm>>,
    at_sec: f64,
    dur_sec: f64,
) -> bool {
    let Some(timeline) = timeline else {
        return false;
    };
    let Some(clip) = timeline
        .clips
        .iter()
        .find(|clip| clip.start_sec <= at_sec && at_sec < clip.start_sec + clip.length_sec)
    else {
        return false;
    };
    // Reverse/loop mappings are more complex than expressed here (see `snapshot_covered`).
    if clip.reversed {
        return false;
    }
    let take = clip
        .takes
        .get(clip.active_take_index())
        .or_else(|| clip.takes.first());
    if take.is_some_and(|take| take.loop_enabled) {
        return false;
    }
    let ratio = take
        .map(|take| f64::from(take.playback_rate))
        .unwrap_or(f64::from(clip.playback_rate));
    if !ratio.is_finite() || ratio <= 0.0 {
        return false;
    }
    let Some(source_id) = clip.source_path.as_ref() else {
        return false;
    };
    let Some(pcm) = sources.get(source_id) else {
        return false;
    };
    let rate = f64::from(pcm.sample_rate.max(1));
    let source_start = clip.source_start_sec + (at_sec - clip.start_sec) * ratio;
    let lo = (source_start * rate).floor().max(0.0) as usize;
    let hi = ((source_start + dur_sec * ratio) * rate).ceil().max(0.0) as usize;
    let Some(plane) = pcm.planes.first() else {
        return false;
    };
    if lo >= hi || hi > plane.len() {
        return false;
    }
    let window = &plane[lo..hi];
    let silent = window
        .iter()
        .filter(|value| value.abs().is_finite() && value.abs() <= SNAPSHOT_HOLE_FLOOR)
        .count();
    silent * 20 >= window.len() * 19
}

/// Silence floor: below it is digital zero (or a residual noise floor).
const SNAPSHOT_HOLE_FLOOR: f32 = 1e-6;
/// Threshold for "signal on both sides" (full scale = 1.0): about -40 dBFS.
const SNAPSHOT_HOLE_SIGNAL: f32 = 0.01;
/// Holes shorter than 2 ms are inaudible (96 frames at 48 kHz); not reported.
const SNAPSHOT_HOLE_MIN_FRAMES: usize = 96;
/// Holes longer than 250 ms are normal silence (breaths / gaps); not reported.
const SNAPSHOT_HOLE_MAX_FRAMES: usize = 12_000;
/// How far to look on each side (100 ms at 48 kHz).
const SNAPSHOT_HOLE_LOOKAROUND: usize = 4_800;
