//! Host adapter binding, region-to-item geometry solving, inventory refresh and backoff.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/binding.md
use super::*;
use hifishifter_plugin_core::sync;
const HOST_QUERY_BUSY: &str = "host query deferred: document transaction busy";

/// Authorization stamp of one host query: freezes which version of the facts an enumeration
/// started from. Only `assignment` is the per-instance authorization criterion.
#[derive(Clone)]
pub(super) struct HostQueryStamp {
    pub(super) document: Arc<super::document::DocumentSession>,
    /// Document model generation (`DocumentSession::revision`).
    pub(super) model: u64,
    /// Document-level scope version: cache tokens only, never used for this instance's auth.
    pub(super) scope: u64,
    /// This instance's assignment version: the only per-instance authorization criterion.
    pub(super) assignment: u64,
    /// Region keys assigned to this instance for this round (used to build geometry/inventory).
    pub(super) keys: Vec<u64>,
}

impl ExtensionOwner {
    pub fn startup_stage(&self, stage: crate::startup::Stage) {
        self.startup
            .mark(stage, self.bound_document_id.load(Ordering::Acquire));
    }

    /// Component termination is independent of `Arc` liveness (stale entries lose edit rights).
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    /// Extension instance pointer while bound and alive; callers must compare document identity via
    /// `existing_binding_raw_for` (this variant is for same-document diagnostics and tests).
    pub fn existing_binding_raw(
        &self,
    ) -> Option<*const ara2_bridge::sys::ARAPlugInExtensionInstance> {
        if self.is_closed() {
            return None;
        }
        self.binding
            .lock_or_recover()
            .as_ref()
            .map(ara2_bridge::plugin::ExtensionBinding::as_raw)
    }
    /// Reuses the existing extension instance only when open and bound to `document`.
    pub(crate) fn existing_binding_raw_for(
        &self,
        document: super::ownership::DocumentId,
    ) -> Option<*const ara2_bridge::sys::ARAPlugInExtensionInstance> {
        if self.is_closed()
            || self.bound_document_id.load(Ordering::Acquire) != document
            || self.bound_document_id.load(Ordering::Acquire) == 0
        {
            return None;
        }
        self.existing_binding_raw()
    }
    pub(crate) fn bound_document_id(&self) -> Option<super::ownership::DocumentId> {
        let id = self.bound_document_id.load(Ordering::Acquire);
        (id != 0).then_some(id)
    }
    pub(crate) fn has_binding(&self) -> bool {
        self.binding.lock_or_recover().is_some()
    }
    /// Whether this instance ever bound an ARA document (survives document close); `ara_entry`
    /// chooses between reuse and companion reset with it.
    pub fn was_bound_before(&self) -> bool {
        self.bound_once.load(Ordering::Acquire)
    }
    /// Whether the realtime stream is advancing now (decides if an update revokes the permit).
    pub(crate) fn realtime_flow_active(&self) -> bool {
        self.realtime_flow.load(Ordering::Acquire)
    }
    /// Read-cursor seam readings (the audio thread only writes atomics).
    pub(crate) fn seam_summary(&self) -> String {
        let geometry = &self.streams[ProcessStream::Realtime.index()];
        format!(
            "seam(pos={} corr={} max={} jumps={} last_jump={} counted={} cov(holes={} frames={}))",
            self.rt_last_read_position.load(Ordering::Acquire),
            self.position_corrections.load(Ordering::Relaxed),
            self.max_correction_frames.load(Ordering::Relaxed),
            geometry.jumps.load(Ordering::Acquire),
            geometry.last_jump.load(Ordering::Acquire),
            geometry.counted_blocks.load(Ordering::Acquire),
            self.tape_holes.load(Ordering::Relaxed),
            self.tape_hole_frames.load(Ordering::Relaxed),
        )
    }
    pub(crate) fn note_companion_reset(&self) {
        self.companion_resets.fetch_add(1, Ordering::Relaxed);
    }
    pub fn has_no_assignments(&self) -> bool {
        self.assignments.lock_or_recover().is_empty()
    }

    pub fn assignments_snapshot(&self, instance: i32) -> Vec<u64> {
        self.assignments
            .lock_or_recover()
            .get(&instance)
            .cloned()
            .unwrap_or_default()
    }

    pub fn companion_reset_count(&self) -> u64 {
        self.companion_resets.load(Ordering::Relaxed)
    }
    pub(crate) fn note_restore_pending(&self) {
        // Keep the error text while retrying after a failure; clear it only on success.
        self.restore_status
            .store(RESTORE_PENDING, Ordering::Release);
    }
    /// Records "waiting for a specific moment, not a failure" (timeline unpublished, ...).
    pub(crate) fn note_restore_waiting(&self, reason: &str) {
        self.restore_status
            .store(RESTORE_PENDING, Ordering::Release);
        *self.restore_pending_reason.lock_or_recover() = Some(reason.to_owned());
    }
    pub(super) fn note_restore_applied(&self) {
        self.restore_status
            .store(RESTORE_APPLIED, Ordering::Release);
        *self.restore_error.lock_or_recover() = None;
        *self.restore_pending_reason.lock_or_recover() = None;
        self.restore_applied_generation
            .fetch_add(1, Ordering::Relaxed);
    }
    pub fn mark_component_state_saved(&self) {
        self.component_state_saved
            .store(true, std::sync::atomic::Ordering::Release);
    }
    pub fn component_state_saved(&self) -> bool {
        self.component_state_saved
            .load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn note_restore_failed(&self, error: &str) {
        self.restore_status.store(RESTORE_FAILED, Ordering::Release);
        *self.restore_error.lock_or_recover() = Some(error.to_owned());
        *self.restore_pending_reason.lock_or_recover() = None;
    }
    pub(crate) fn restore_report(&self) -> (u8, Option<String>, u64) {
        (
            self.restore_status.load(Ordering::Acquire),
            self.restore_error.lock_or_recover().clone(),
            self.restore_applied_generation.load(Ordering::Relaxed),
        )
    }
    /// Language-neutral restore status name (the frontend looks it up in its catalog).
    pub fn restore_status_name(&self) -> &'static str {
        match self.restore_status.load(Ordering::Acquire) {
            RESTORE_APPLIED => "applied",
            RESTORE_PENDING => "pending",
            RESTORE_FAILED => "failed",
            _ => "never",
        }
    }
    /// Readable reason while a restore is pending (`None` on success, failure or no payload).
    pub(crate) fn restore_pending_reason(&self) -> Option<String> {
        self.restore_pending_reason.lock_or_recover().clone()
    }
    pub(super) fn reset_restore_report(&self) {
        self.restore_status.store(RESTORE_NEVER, Ordering::Release);
        *self.restore_error.lock_or_recover() = None;
        *self.restore_pending_reason.lock_or_recover() = None;
        self.restore_applied_generation.store(0, Ordering::Relaxed);
    }
    pub(crate) fn restore_failed(&self) -> bool {
        self.restore_status.load(Ordering::Acquire) == RESTORE_FAILED
    }
    /// Drops this instance's host geometry cache; required after every host write-back.
    pub(crate) fn invalidate_host_geometry_cache(&self) {
        self.host_geometry.lock_or_recover().take();
    }

    /// Clears the geometry cache of all renderer instances (document-level shared state).
    pub(crate) fn invalidate_all_host_geometry_caches(document: &super::document::DocumentSession) {
        for owner in document.renderer_owners() {
            owner.invalidate_host_geometry_cache();
        }
    }

    /// The single finalizer after a host write-back: clears sample time and geometry caches.
    pub(crate) fn note_host_write_completed(document: &super::document::DocumentSession) {
        *document.ui_inventory_stamp.lock_or_recover() = None;
        *document.ui_inventory_sampled_at.lock_or_recover() = None;
        Self::invalidate_all_host_geometry_caches(document);
        document.note_presentation_changed();
    }

    pub(crate) fn editor_document(&self) -> Result<Arc<super::document::DocumentSession>, String> {
        if self.is_closed() {
            return Err(crate::editor::errors::FX_PROCESSOR_CLOSED.error());
        }
        self.document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .filter(|document| document.is_alive())
            .ok_or_else(|| {
                // "Never bound" and "bound then closed" need different wording.
                if self.bound_once.load(Ordering::Acquire) {
                    crate::editor::errors::DOCUMENT_CLOSED.error()
                } else {
                    crate::editor::errors::ARA_NOT_BOUND.error()
                }
            })
    }
    /// Records the host's entry-point identity (`clap_host_t.name/version`); first non-empty only.
    pub fn note_host_self_report(&self, name: Option<&str>, version: Option<&str>) {
        let name = name.unwrap_or_default().trim();
        if name.is_empty() {
            return;
        }
        let version = version.unwrap_or_default().trim().to_owned();
        let mut slot = self.host_self_report.lock_or_recover();
        if slot.is_none() {
            *slot = Some((name.to_owned(), version));
        }
    }

    pub(crate) fn host_self_report(&self) -> Option<(String, String)> {
        self.host_self_report.lock_or_recover().clone()
    }

    /// Host application name (native adapter, process probe, self-report); diagnostic only.
    pub fn host_app_name(&self) -> Option<String> {
        self.host_backend()
            .app_name()
            .map(str::to_owned)
            .or_else(crate::host_identity::host_application_name)
            .or_else(|| self.host_self_report().map(|(name, _)| name))
    }

    pub fn host_app_version(&self) -> Option<String> {
        self.host_backend()
            .app_version()
            .map(str::to_owned)
            .or_else(|| {
                self.host_self_report()
                    .map(|(_, version)| version)
                    .filter(|version| !version.is_empty())
            })
    }

    /// Latest host editor-view selection (`notifySelection`); readable from any thread.
    pub(crate) fn host_view_selection(
        &self,
    ) -> Option<ara2_bridge::plugin::ExtensionViewSelection> {
        if self.is_closed() {
            return None;
        }
        self.binding
            .lock_or_recover()
            .as_ref()
            .and_then(ara2_bridge::plugin::ExtensionBinding::view_selection)
    }
    /// Health probe snapshot: atomics/weak refs only, never creates a session or takes a document
    /// transaction (GUI/actor ABBA); allowed reads are listed in the design notes.
    pub(crate) fn health_snapshot(&self) -> serde_json::Value {
        let capture = self.capture_session_if_initialized();
        let document = self
            .document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade);
        let document_alive = document
            .as_ref()
            .is_some_and(|document| document.is_alive());
        let clip_count = capture
            .as_ref()
            .map_or(0, |session| session.clip_count())
            .max(
                document
                    .as_ref()
                    .map_or(0, |document| document.editor_clip_count()),
            );
        let mode = match self.mode() {
            InstanceMode::Ara => "ara",
            InstanceMode::Capture => "capture",
            InstanceMode::Undetermined => "undetermined",
        };
        serde_json::json!({
            "ok": true,
            "closed": self.is_closed(),
            "bound": self.is_bound(),
            "bound_once": self.bound_once.load(Ordering::Acquire),
            "mode": mode,
            "document_alive": document_alive,
            "session_initialized": capture.is_some()
                || document.as_ref().is_some_and(|document| document.editor_initialized()),
            "host_kind": self.host_backend().kind().as_str(),
            "model_available": hifishifter_kernel::world_vocoder::is_available(),
            "clip_count": clip_count,
        })
    }

    /// Whether this instance is attached to a live ARA document now.
    pub fn is_ara_bound(&self) -> bool {
        self.document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .is_some_and(|document| document.is_alive())
    }

    /// Whether an editing session is available: ARA-bound, or never bound (own Capture session).
    pub fn editor_available(&self) -> bool {
        self.is_ara_bound() || !self.bound_once.load(Ordering::Acquire)
    }
    /// This instance's run mode; lock-free (audio thread). Either source saying ARA means ARA.
    pub fn mode(&self) -> InstanceMode {
        if self.bound_once.load(Ordering::Acquire) {
            return InstanceMode::Ara;
        }
        InstanceMode::from_raw(self.binding_mode.load(Ordering::Acquire))
    }

    pub(crate) fn note_ara_bound(&self) {
        self.binding_mode
            .store(InstanceMode::Ara.raw(), Ordering::Release);
        // A view opened before the binding may exist: let the view timer re-send bootstrap.
        self.bootstrap_changed.store(true, Ordering::Release);
    }

    pub(crate) fn take_bootstrap_changed(&self) -> bool {
        self.bootstrap_changed.swap(false, Ordering::AcqRel)
    }

    /// Records "binding window closed with no binding" (Capture mode); the caller decides closure.
    pub fn note_binding_window_closed_without_ara(&self) {
        // Never fall back once bound: that would demote a working ARA instance to Capture.
        if self.bound_once.load(Ordering::Acquire) {
            return;
        }
        let _ = self.binding_mode.compare_exchange(
            InstanceMode::Undetermined.raw(),
            InstanceMode::Capture.raw(),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// Records when the host called `setActive(true)` (the close point of the ARA binding window).
    pub fn note_component_activated(&self) {
        let mut at = self.set_active_at.lock_or_recover();
        if at.is_none() {
            *at = Some(std::time::Instant::now());
        }
    }

    /// Whether the binding window is closed (activated, grace period passed, no ARA binding).
    pub(super) fn binding_window_closed(&self) -> bool {
        self.set_active_at
            .lock_or_recover()
            .is_some_and(|at| at.elapsed() >= ARA_BINDING_GRACE)
    }

    /// Settles the run-mode verdict (idempotent). Takes a lock: never call from the audio thread.
    pub(crate) fn resolve_binding_mode(&self) {
        if self.is_ara_bound() {
            return;
        }
        if self.binding_window_closed() {
            self.note_binding_window_closed_without_ara();
        }
    }

    /// UI timer tick: settles the run mode and, once, explains a missing ARA binding.
    pub(crate) fn note_editor_tick(self: &Arc<Self>) {
        if self.is_ara_bound() {
            return;
        }
        // Settle the mode before the report-once early return (the mode is a fact).
        if !self.binding_window_closed() {
            // Not activated yet or still in the grace period: any verdict would be early.
            return;
        }
        self.note_binding_window_closed_without_ara();
        // No maintenance here: spare buffers and the host clock live outside the window.
        if self
            .ara_binding_absent_reported
            .swap(true, Ordering::AcqRel)
        {
            return;
        }
        let host = self
            .host_app_name()
            .unwrap_or_else(|| "this host".to_owned());
        // Report the time since activation; the criterion itself is `binding_window_closed`.
        let elapsed = (*self.set_active_at.lock_or_recover())
            .map(|at| at.elapsed())
            .unwrap_or_default();
        // A plain insert is a supported mode (Capture path), so this is info, not a warning.
        log::info!(
            "[ara] no ARA binding {:.0}s after setActive: {host} is running this instance as a \
             plain insert, so this instance uses the Capture path (capture the host's playback \
             into the plug-in). Insert the plug-in from the host's ARA entry instead if you want \
             to edit the host's clips directly.",
            elapsed.as_secs_f32()
        );
    }

    /// Initializes the typed extension kept on the host UI/model thread.
    /// # Safety
    /// `context` must be a live host `FUnknown` during host initialization.
    pub unsafe fn bind_host_adapter(&self, context: *mut std::ffi::c_void) {
        // SAFETY: the caller guarantees `context` is a live `FUnknown` during initialization.
        unsafe { self.bind_host_adapter_inner(context, false) }
    }

    /// Forces the host adapter to be rebuilt at entry points like `setActive`.
    ///
    /// # Safety
    /// `context` must be a host interface owned by this component and valid for its lifetime.
    pub unsafe fn rebind_host_adapter(&self, context: *mut std::ffi::c_void) {
        // SAFETY: same as `bind_host_adapter`.
        unsafe { self.bind_host_adapter_inner(context, true) }
    }

    /// Whether the native host adapter is unusable (unbound, or bound on another thread).
    pub fn native_adapter_unavailable(&self) -> bool {
        self.native_host().is_none() || self.host_adapter_thread_mismatch()
    }

    pub fn host_adapter_thread_mismatch(&self) -> bool {
        self.native_host()
            .is_some_and(|host| host.bound_thread() != std::thread::current().id())
    }

    pub(super) unsafe fn bind_host_adapter_inner(
        &self,
        context: *mut std::ffi::c_void,
        force: bool,
    ) {
        let bound = self.document.lock_or_recover().is_some();
        let stamp = if bound && !force {
            match self.host_query_stamp() {
                Ok(stamp) => Some(stamp),
                Err(_) => return,
            }
        } else {
            None
        };
        let authorized = || {
            !self.is_closed()
                && match &stamp {
                    Some(stamp) => self.host_query_authorized(stamp),
                    // Non-forced: a present document means the host is binding; forced: open only.
                    None => force || self.document.lock_or_recover().is_none(),
                }
        };
        let host = unsafe { crate::host::NativeHost::from_context(context, authorized) }
            .map(|host| crate::host::adapter::HostBackend::Native(Arc::new(host)));
        if !authorized() {
            return;
        }
        crate::log_line(&format!(
            "native host extension available={} (force={force}, thread={:?})",
            host.is_some(),
            std::thread::current().id()
        ));
        let old = std::mem::replace(&mut *self.host.lock_or_recover(), host);
        drop(old);
        self.host_geometry.lock_or_recover().take();
    }
    /// Freezes the facts an enumeration starts from (may wait briefly); periodic ticks use
    /// [`Self::try_host_query_stamp`].
    pub(super) fn host_query_stamp(&self) -> Result<HostQueryStamp, String> {
        self.host_query_stamp_with(true)
    }

    /// For periodic ticks: never waits; returns [`HOST_QUERY_BUSY`] so the tick is skipped.
    pub(super) fn try_host_query_stamp(&self) -> Result<HostQueryStamp, String> {
        self.host_query_stamp_with(false)
    }

    fn host_query_stamp_with(&self, wait: bool) -> Result<HostQueryStamp, String> {
        let document = match self.editor_document() {
            Ok(document) => document,
            Err(error) => {
                // Leave a trace, but skip Capture and never-bound instances (mode undetermined).
                if self.mode() != InstanceMode::Capture && self.was_bound_before() {
                    hifishifter_kernel::log_limiter::emit_limited_key(
                        log::Level::Warn,
                        "ara.stamp.no-document",
                        format_args!("[ara] host query skipped (no document): {error}"),
                    );
                }
                return Err(error);
            }
        };
        // Waiting on a background transaction from the host thread can deadlock; ticks never wait.
        let transaction = if wait {
            document.host_query_transaction()
        } else {
            document.try_transaction()
        };
        let _transaction = transaction.ok_or_else(|| HOST_QUERY_BUSY.to_owned())?;
        if self.is_closed() || !document.is_alive() {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.stamp.closed",
                format_args!(
                    "[ara] host query skipped: owner closed={} document alive={}",
                    self.is_closed(),
                    document.is_alive()
                ),
            );
            return Err("host query document/owner closed".into());
        }
        let keys = match self.host_assigned_regions(&document) {
            Ok(keys) => keys,
            Err(error) => {
                // Separate key from "document closed" so an empty `assignments` is identifiable.
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.stamp.no-assignment",
                    format_args!("[ara] host query skipped (no usable assignment): {error}"),
                );
                return Err(error);
            }
        };
        let model = document.revision.load(Ordering::Acquire);
        let scope = document.scope_revision.load(Ordering::Acquire);
        let assignment = self.assignment_revision();
        // Drop the transaction guard (it borrows `document`) before moving `document`.
        drop(_transaction);
        Ok(HostQueryStamp {
            document,
            model,
            scope,
            assignment,
            keys,
        })
    }
    /// This instance's assignment version (`pub(crate)`: `render::document` records it).
    pub(crate) fn assignment_revision(&self) -> u64 {
        self.assignment_revision.load(Ordering::Acquire)
    }
    /// Whether the stamp is still valid: four atomic reads, no transaction.
    pub(super) fn host_query_authorized(&self, stamp: &HostQueryStamp) -> bool {
        !self.is_closed()
            && stamp.document.is_alive()
            && self
                .editor_document()
                .is_ok_and(|current| Arc::ptr_eq(&current, &stamp.document))
            && stamp.document.revision.load(Ordering::Acquire) == stamp.model
            && self.assignment_revision() == stamp.assignment
    }
    /// The regions this instance should see: the single criterion in the repo. Filters per key;
    /// `role == None` unions all roles, `Some(bits)` restricts (render path); only union-semantics
    /// callers may pass `allow_document_derived`.
    pub(crate) fn assigned_scope(
        &self,
        document: &super::document::DocumentSession,
        role: Option<u32>,
        allow_document_derived: bool,
    ) -> Result<AssignedScope, String> {
        let pick = |map: &std::collections::HashMap<i32, Vec<u64>>| -> BTreeSet<u64> {
            match role {
                Some(bits) => map
                    .get(&(bits as i32))
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .collect(),
                None => map.values().flatten().copied().collect(),
            }
        };
        let mut keys = {
            let assignments = self.assignments.lock_or_recover();
            pick(&assignments)
        };
        let declared = {
            let sequences = self.sequences.lock_or_recover();
            pick(&sequences)
        };
        let members = document.sequence_regions.lock_or_recover();
        // Derive only when both are empty ("not told yet", never "told empty").
        let derived = keys.is_empty() && declared.is_empty() && allow_document_derived;
        let mut source = if derived {
            ScopeSource::DocumentDerived
        } else {
            ScopeSource::HostAssignment
        };
        if derived {
            for regions in members.values() {
                keys.extend(regions.iter().copied());
            }
        } else {
            for sequence in declared {
                // Skip unknown sequences: the host creates sequences before regions.
                if let Some(regions) = members.get(&sequence) {
                    keys.extend(regions.iter().copied());
                }
            }
        }
        drop(members);
        // Filter per key (`resolve` is all-or-nothing); matches the write path's `owner_of`.
        let mut dropped = 0usize;
        let keys = {
            let owners = region_owners().lock_or_recover();
            keys.into_iter()
                .filter(|key| {
                    if owners.owner_of(*key) == Some(document.id) {
                        true
                    } else {
                        dropped += 1;
                        false
                    }
                })
                .collect::<Vec<_>>()
        };
        if dropped > 0 {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.scope.dropped",
                format_args!(
                    "[ara] {dropped} assigned region key(s) are not owned by this document \
                     (destroyed, or re-sent by the host after a split); the rest of the scope \
                     is unaffected"
                ),
            );
        }
        if keys.is_empty() {
            source = ScopeSource::Empty;
        }
        Ok(AssignedScope { keys, source })
    }

    /// Geometry binding must cover all of the owner's assigned roles, not just playback.
    pub(super) fn host_assigned_regions(
        &self,
        document: &super::document::DocumentSession,
    ) -> Result<Vec<u64>, String> {
        // Read paths may use document-derived scope but must not fail on one stale key.
        Ok(self.assigned_scope(document, None, true)?.keys)
    }
    /// UI/model thread only. Identity comes from the direct parent take (exactly one region);
    /// multi-region owners use [`Self::host_geometries`].
    pub(crate) fn host_geometry(
        &self,
    ) -> Result<crate::host::geometry::BoundHostGeometry, GeometryFailure> {
        let stamp = self.host_query_stamp()?;
        let [region_key] = stamp.keys.as_slice() else {
            return Err("host geometry requires exactly one assigned ARA region".into());
        };
        let region = stamp
            .document
            .regions
            .lock_or_recover()
            .get(region_key)
            .cloned()
            .ok_or("assigned ARA region unavailable")?;
        let host = self.native_host().ok_or("host extension unavailable")?;
        let geometry = host.geometry(|| self.host_query_authorized(&stamp))?;
        if !compatible(geometry.start_sec, region.start_in_playback_time)
            || !compatible(geometry.duration_sec, region.duration_in_playback_time)
        {
            return Err(GeometryFailure::Structural(BINDING_GEOMETRY_INCOMPATIBLE));
        }
        if !self.host_query_authorized(&stamp) {
            return Err("host geometry authorization revoked".into());
        }
        Ok(crate::host::geometry::BoundHostGeometry {
            region_key: *region_key,
            geometry,
        })
    }

    /// Resolves host geometry per region for multi-region owners; unmatched regions stay unbound.
    pub(super) fn host_geometries(
        &self,
    ) -> Result<Vec<crate::host::geometry::BoundHostGeometry>, GeometryFailure> {
        let stamp = self.host_query_stamp()?;
        if stamp.keys.is_empty() {
            return Err("no assigned ARA region".into());
        }
        // 1. Verify cached bindings first (WP-9 / RC-9): enumeration is O(item x region) calls.
        if let Some(verified) = self.verify_cached_bindings(&stamp) {
            self.note_binding_verified(&stamp, verified.len());
            return Ok(verified);
        }
        // 2. Backoff gate: re-solving must back off when the region set keeps failing to bind.
        let now = std::time::Instant::now();
        {
            let mut retry = self.binding_retry.lock_or_recover();
            retry.begin_round(&stamp.keys);
            if !retry.may_solve(now) {
                self.report_binding_readout(0, &retry, now);
                return Err(GeometryFailure::Structural(BINDING_AWAITING_HOST_AUDIO));
            }
        }
        // 3. Solve from the published inventory first (WP-6 / RC-6); enumerate on failure.
        if let Some(bound) = self.solve_from_published_inventory(&stamp) {
            {
                let mut retry = self.binding_retry.lock_or_recover();
                retry.note_resolved();
                self.report_binding_readout(bound.len(), &retry, now);
            }
            return Ok(bound);
        }
        let host = self.native_host().ok_or("host extension unavailable")?;
        let authorized = || self.host_query_authorized(&stamp);
        // Candidates are narrowed by placement (take FX see only their own take's items).
        let scope = host.ui_scope(&authorized, &stamp.document.adopted_track_ids())?;
        // An incomplete candidate set must not be used for binding: retry next round.
        if !scope.complete {
            return Err(format!(
                "host geometry enumeration was incomplete: {}",
                scope.reason.as_deref().unwrap_or("unknown reason")
            )
            .into());
        }
        let candidates = scope
            .tracks
            .into_iter()
            .flat_map(|track| track.items.into_iter().map(|item| item.geometry))
            .collect::<Vec<_>>();
        let mut bound = Vec::new();
        let mut unmatched = Vec::new();
        for key in &stamp.keys {
            let region = stamp
                .document
                .regions
                .lock_or_recover()
                .get(key)
                .cloned()
                .ok_or("assigned ARA region unavailable")?;
            // Previous binding: stability preference among geometry-identical candidates.
            let preferred = stamp
                .document
                .region_items
                .lock_or_recover_ranked(sync::LockRank::RegionItems)
                .get(key)
                .cloned();
            match unique_geometry_for_region(&region, &candidates, preferred.as_deref()) {
                Some(geometry) => bound.push(crate::host::geometry::BoundHostGeometry {
                    region_key: *key,
                    geometry,
                }),
                None => unmatched.push(*key),
            }
        }
        // One item may own N regions (looped items); uniqueness comes from the binding criterion.
        let claimed = bound.len();
        // Logged only when the readout changes (see `report_binding`).
        self.report_binding(&BindingReport {
            assigned: stamp.keys.clone(),
            bound: bound.iter().map(|entry| entry.region_key).collect(),
            unmatched: unmatched.clone(),
            dropped: claimed.saturating_sub(bound.len()),
            candidates: candidates.len(),
        });
        if bound.is_empty() {
            // Nothing bound: record a failure; the error must match the backoff state.
            let awaiting = {
                let mut retry = self.binding_retry.lock_or_recover();
                retry.note_failed(now);
                let awaiting = retry.is_awaiting(now);
                self.report_binding_readout(0, &retry, now);
                awaiting
            };
            return Err(GeometryFailure::Structural(if awaiting {
                BINDING_AWAITING_HOST_AUDIO
            } else {
                BINDING_NO_UNIQUE_ITEM
            }));
        }
        if !self.host_query_authorized(&stamp) {
            return Err("host geometry authorization revoked".into());
        }
        {
            let mut retry = self.binding_retry.lock_or_recover();
            retry.note_resolved();
            self.report_binding_readout(bound.len(), &retry, now);
        }
        Ok(bound)
    }

    /// Solves a binding from the published inventory; `None` falls back to enumeration (never for
    /// take FX or an incomplete inventory).
    fn solve_from_published_inventory(
        &self,
        stamp: &HostQueryStamp,
    ) -> Option<Vec<crate::host::geometry::BoundHostGeometry>> {
        if !stamp.document.inventory_is_complete() {
            return None;
        }
        if self.host_placement().is_take_fx() {
            return None;
        }
        let host = self.native_host()?;
        let authorized = || self.host_query_authorized(stamp);
        // One host call to learn which track this is; everything else uses the local table.
        let root_guid = host
            .direct_track_target(&authorized)
            .ok()?
            .inventory_guid()
            .to_owned();
        let candidates = {
            let tracks = stamp.document.ui_tracks_snapshot();
            if !tracks.contains_key(&root_guid) {
                return None;
            }
            let mut wanted: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
            wanted.insert(root_guid.as_str());
            let mut frontier: Vec<&str> = vec![root_guid.as_str()];
            while let Some(parent) = frontier.pop() {
                for (guid, track) in tracks.iter() {
                    if track.parent_guid.as_deref() == Some(parent) && wanted.insert(guid.as_str())
                    {
                        frontier.push(guid.as_str());
                    }
                }
            }
            let mut seen = std::collections::BTreeSet::new();
            tracks
                .values()
                .filter(|track| wanted.contains(track.guid.as_str()))
                .flat_map(|track| track.items.iter())
                .filter(|item| seen.insert(item.geometry.item_id.clone()))
                .map(|item| item.geometry.clone())
                .collect::<Vec<_>>()
        };
        if candidates.is_empty() {
            return None;
        }
        let regions = stamp.document.regions.lock_or_recover();
        let items = stamp.document.region_items_snapshot();
        let mut bound = Vec::with_capacity(stamp.keys.len());
        for key in &stamp.keys {
            let region = regions.get(key)?;
            let preferred = items.get(key).map(String::as_str);
            let geometry = unique_geometry_for_region(region, &candidates, preferred)?;
            bound.push(crate::host::geometry::BoundHostGeometry {
                region_key: *key,
                geometry,
            });
        }
        (!bound.is_empty()).then_some(bound)
    }

    /// Verifies the previous binding from local facts only (no host call); `None` on an incomplete
    /// inventory.
    fn verify_cached_bindings(
        &self,
        stamp: &HostQueryStamp,
    ) -> Option<Vec<crate::host::geometry::BoundHostGeometry>> {
        if !stamp.document.inventory_is_complete() {
            return None;
        }
        // Collect the wanted pairs first, then the inventory (short, non-nested locks).
        let wanted = {
            let regions = stamp.document.regions.lock_or_recover();
            let items = stamp.document.region_items_snapshot();
            let mut wanted = Vec::with_capacity(stamp.keys.len());
            for key in &stamp.keys {
                let item_id = items.get(key)?.clone();
                let region = regions.get(key)?;
                wanted.push((
                    *key,
                    item_id,
                    region.start_in_playback_time,
                    region.duration_in_playback_time,
                ));
            }
            wanted
        };
        let mut bound = Vec::with_capacity(wanted.len());
        {
            let tracks = stamp.document.ui_tracks_snapshot();
            // Item GUIDs are unique: borrow a guid -> geometry table instead of cloning.
            let by_id = tracks
                .values()
                .flat_map(|track| track.items.iter())
                .map(|item| (item.geometry.item_id.as_str(), &item.geometry))
                .collect::<std::collections::HashMap<_, _>>();
            for (key, item_id, region_start, region_duration) in &wanted {
                let geometry = by_id.get(item_id.as_str())?;
                if !region_still_inside_item(
                    *region_start,
                    *region_duration,
                    geometry.start_sec,
                    geometry.duration_sec,
                ) {
                    return None;
                }
                bound.push(crate::host::geometry::BoundHostGeometry {
                    region_key: *key,
                    geometry: (*geometry).clone(),
                });
            }
        }
        Some(bound)
    }

    fn note_binding_verified(&self, stamp: &HostQueryStamp, bound: usize) {
        let now = std::time::Instant::now();
        let mut retry = self.binding_retry.lock_or_recover();
        retry.begin_round(&stamp.keys);
        retry.note_verified();
        self.report_binding_readout(bound, &retry, now);
    }

    /// Binding readout, deduplicated by conclusion rather than by growing counters.
    fn report_binding_readout(&self, bound: usize, retry: &BindingRetry, now: std::time::Instant) {
        let awaiting = retry.is_awaiting(now);
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Info,
            "ara.binding.readout",
            (bound, awaiting, retry.failures()),
            || {
                format!(
                    "[ara] binding: bound={bound} verified={} re-solved={} awaiting={} failures={}",
                    retry.verified,
                    retry.resolved,
                    retry.awaiting,
                    retry.failures(),
                )
            },
        );
    }

    /// Reports a region -> host item binding readout only when it changes (see [`BindingReport`]).
    pub(super) fn report_binding(&self, report: &BindingReport) {
        if !self.binding_report_is_new(report) {
            return;
        }
        let detail = format!(
            "{} assigned, {} bound, {} unmatched, {} dropped (candidates={})",
            report.assigned.len(),
            report.bound.len(),
            report.unmatched.len(),
            report.dropped,
            report.candidates
        );
        // Key on the readout itself so distinct readouts are limited independently.
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            &format!("ara:binding-report:{detail}"),
            format_args!("[ara] region→item binding: {detail}"),
        );
    }

    /// Playback-time ranges `(start, end)` of this instance's assigned regions.
    pub(super) fn assigned_region_ranges(
        document: &super::document::DocumentSession,
        keys: &[u64],
    ) -> Vec<(f64, f64)> {
        let regions = document.regions.lock_or_recover();
        keys.iter()
            .filter_map(|key| regions.get(key))
            .map(|region| {
                let start = region.start_in_playback_time;
                (start, start + region.duration_in_playback_time)
            })
            .collect()
    }

    /// Whether this readout is new (and records it); pure state logic for unit tests.
    pub(super) fn binding_report_is_new(&self, report: &BindingReport) -> bool {
        // All bound: clear the fingerprint so the next real failure is always reported.
        if report.unmatched.is_empty() && report.dropped == 0 {
            self.binding_report.lock_or_recover().take();
            return false;
        }
        let mut last = self.binding_report.lock_or_recover();
        if last.as_ref() == Some(report) {
            return false;
        }
        *last = Some(report.clone());
        true
    }

    /// Re-enumeration interval: [`HOST_ENUMERATION_INTERVAL`], or stepped backoff (max 4 s).
    pub(super) fn enumeration_interval(&self) -> std::time::Duration {
        match self
            .enumeration_backoff
            .load(std::sync::atomic::Ordering::Acquire)
        {
            0 => HOST_ENUMERATION_INTERVAL,
            1..=2 => std::time::Duration::from_millis(250),
            3..=5 => std::time::Duration::from_secs(1),
            _ => std::time::Duration::from_secs(4),
        }
    }

    /// Updates the backoff tier from a geometry solve result.
    pub(super) fn note_geometry_outcome(
        &self,
        geometry: &Result<Vec<crate::host::geometry::BoundHostGeometry>, GeometryFailure>,
        revision: Option<i32>,
    ) {
        let Err(error) = geometry else {
            self.enumeration_backoff
                .store(0, std::sync::atomic::Ordering::Release);
            *self.last_failed_revision.lock_or_recover() = None;
            return;
        };
        if !error.is_structural() {
            // Revoked / closed / extension gone: state changes, not structural problems.
            return;
        }
        let mut last = self.last_failed_revision.lock_or_recover();
        if *last != Some(revision) {
            // Revision changed (the user edited): back to full speed, do not count this attempt.
            *last = Some(revision);
            self.enumeration_backoff
                .store(0, std::sync::atomic::Ordering::Release);
            return;
        }
        let _ = self.enumeration_backoff.fetch_update(
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
            |level| Some(level.saturating_add(1)),
        );
    }

    /// Actor/worker consume only UI-frozen values; never calls the host.
    #[cfg(test)]
    pub(crate) fn host_geometry_metadata(
        &self,
    ) -> Result<Vec<crate::host::geometry::BoundHostGeometry>, String> {
        let stamp = self.host_query_stamp()?;
        let cached = self
            .host_geometry
            .lock_or_recover()
            .clone()
            .ok_or("host geometry has not been sampled on model/UI thread")?;
        if cached.model != stamp.model
            || cached.scope != stamp.scope
            || !self.host_query_authorized(&stamp)
        {
            return Err("host geometry metadata superseded".into());
        }
        cached.value.map_err(GeometryFailure::into_message)
    }
    /// Caller holds the document transaction; consumes only the authorized cache (no nested locks
    /// or host calls). Returns bindings of assigned regions on which cache and region set agree.
    pub(crate) fn host_geometries_locked(
        &self,
        document: &super::document::DocumentSession,
    ) -> Vec<crate::host::geometry::BoundHostGeometry> {
        let Some((keys, bound)) = self.cached_geometry(document) else {
            return Vec::new();
        };
        bound
            .into_iter()
            .filter(|entry| keys.contains(&entry.region_key))
            .collect()
    }

    /// Latest solve readout `(assigned regions, regions matched to a unique item)`; `None` means no
    /// usable solve (callers must say "still waiting", not "mismatch").
    pub(crate) fn host_geometry_readout(
        &self,
        document: &super::document::DocumentSession,
    ) -> Option<(usize, usize)> {
        let (keys, bound) = self.cached_geometry(document)?;
        Some((keys.len(), bound.len()))
    }

    /// The only accessor of the cached geometry (`None` = no usable solve).
    fn cached_geometry(
        &self,
        document: &super::document::DocumentSession,
    ) -> Option<(Vec<u64>, Vec<crate::host::geometry::BoundHostGeometry>)> {
        if self.is_closed()
            || !document.is_alive()
            || !self
                .editor_document()
                .is_ok_and(|current| std::ptr::eq(Arc::as_ptr(&current), document))
        {
            return None;
        }
        let cached = self.host_geometry.lock_or_recover().clone()?;
        if cached.model != document.revision.load(Ordering::Acquire)
            || cached.scope != document.scope_revision.load(Ordering::Acquire)
        {
            return None;
        }
        let keys = self.host_assigned_regions(document).ok()?;
        let bound = cached.value.ok()?;
        Some((keys, bound))
    }
    /// Latest host audio reading for the GUI payload (read-only, never calls the host).
    pub(crate) fn host_audio_status(&self) -> HostAudioStatus {
        match self.editor_document() {
            Ok(document) => document.host_audio_reading().status,
            // No document: report the default, not the previous document's verdict.
            Err(_) => HostAudioStatus::default(),
        }
    }

    /// Recomputes and publishes the host audio reading every tick (the only writer, WP-1; no early
    /// exits, no host calls).
    pub(crate) fn publish_host_audio_status(&self) {
        let Ok(document) = self.editor_document() else {
            return;
        };
        let folder_depth = *self.host_folder_depth.lock_or_recover();
        let reading = document.publish_host_audio(folder_depth);
        let facts = reading.facts;
        // Log only when the conclusion changes, with the facts (one line shows what is unfinished).
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Info,
            "ara.host-audio.state",
            (
                reading.status.state.as_str(),
                reading.status.waiting_items,
                facts.assigned,
                facts.bound,
                facts.instances,
                facts.solve,
                facts.folder_depth,
            ),
            || {
                format!(
                    "[ara] host audio: state={} waiting={} assigned={} bound={} instances={}                      solve={:?} folder={:?}",
                    reading.status.state.as_str(),
                    reading.status.waiting_items,
                    facts.assigned,
                    facts.bound,
                    facts.instances,
                    facts.solve,
                    facts.folder_depth,
                )
            },
        );
        // Watchdog trigger: the downgrade happens in `publish_host_audio`; log it once here.
        if reading.status.state == HostAudioState::AwaitingBinding
            && facts.instances < facts.assigned
        {
            hifishifter_kernel::log_limiter::emit_on_change(
                log::Level::Warn,
                "ara.host-audio.connecting-timeout",
                (facts.instances, facts.assigned),
                || {
                    format!(
                        "[ara] only {} of {} ARA instance(s) arrived; the connecting state                          exceeded {:?} and was downgraded to awaiting_binding",
                        facts.instances,
                        facts.assigned,
                        crate::render::extension::CONNECTING_WATCHDOG,
                    )
                },
            );
        }
        // This instance's own solve readout (can diverge from the document-wide one).
        let own = self.host_geometry_readout(&document);
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Debug,
            "ara.host-audio.own-solve",
            own,
            || {
                let (assigned, bound) = own.unwrap_or((0, 0));
                format!(
                    "[ara] this instance solved {bound} of {assigned} assigned region(s)                      (document-wide: {} of {})",
                    facts.bound, facts.assigned
                )
            },
        );
    }
    /// This instance's host clock: the document's in ARA mode, the owner's own in Capture mode.
    pub(crate) fn host_clock(&self) -> Option<Arc<super::transport::TransportClock>> {
        match self.editor_document() {
            Ok(document) => Some(document.clock.clone()),
            Err(_) => self.clock.get().cloned(),
        }
    }

    /// Host playback state; `None` means no process context was ever received (not "not playing").
    pub(crate) fn transport_reading(&self) -> Option<crate::editor::host_key_relay::Reading> {
        let clock = self.host_clock()?;
        if !clock.has_reading() {
            return None;
        }
        let (_, playing) = clock.read();
        Some(crate::editor::host_key_relay::Reading { playing })
    }

    /// Full synchronous refresh: clock + geometry + inventory (write-back paths and tests).
    pub fn refresh_host_transport(&self) {
        self.refresh_host_transport_inner(false);
        // Publish here: the inner chain has many early exits and callers read it right after.
        self.publish_host_audio_status();
    }

    /// Resyncs once on foreground return / re-activation (forces a full enumeration).
    pub(crate) fn resume_resync(&self) {
        if let Ok(document) = self.editor_document() {
            *document.ui_inventory_sampled_at.lock_or_recover() = None;
        }
        self.refresh_host_geometry();
        self.refresh_ui_inventory();
        // Notify only; do not fan out prepare (O(N) deliveries on the 20 ms view tick).
        if let Ok(document) = self.editor_document() {
            document.notify_render_input_changed(RenderDirtyReason::HostResync);
        }
    }

    /// Registers a host resync after instance activation (WP-6); the gate enumerates once.
    pub(crate) fn note_instance_activated(&self) {
        let Ok(document) = self.editor_document() else {
            return;
        };
        *document.ui_inventory_sampled_at.lock_or_recover() = None;
        document.note_host_resync_pending();
        document.note_structure_change(crate::render::document::StructureChange::Inventory);
    }

    /// UI timer path: clock every tick; geometry/inventory throttled by
    /// [`ExtensionOwner::enumeration_interval`] (throttling belongs only to this caller).
    pub(crate) fn refresh_host_transport_tick(&self) {
        // Leader only: enumerates the host project (see `routing::live_document_leaders`).
        debug_assert!(
            cfg!(test) || self.view_attached() || !self.is_bound(),
            "the document heartbeat must only run on a view-attached leader"
        );
        // Content-invalidation fallback for callbacks that occur outside an editing session.
        if let Ok(document) = self.editor_document() {
            document.flush_content_invalidation();
        }
        // Bypass reading first: it decides whether this edit synthesizes.
        self.poll_host_bypass();
        // T5: the editor window gets no `WM_ACTIVATEAPP`; detect resume from the timer gap.
        let resumed = {
            let mut last = self.last_view_tick.lock_or_recover();
            let now = std::time::Instant::now();
            let resumed = last.is_some_and(|at| now.duration_since(at) >= FOREGROUND_RESUME_GAP);
            *last = Some(now);
            resumed
        };
        if resumed {
            // Debug and rate limited (resume is routine); the limit only affects the message.
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Debug,
                "ara.view-timer.resume",
                format_args!(
                    "[ara] the view timer resumed after a long gap; resyncing host geometry and inventory"
                ),
            );
            self.resume_resync();
        }
        // T4: self-heal must precede gating (no stamp is available exactly when healing is needed).
        // T-R4: the view timer re-attaches the host timer (`ensure_host_timer`, idempotent).
        if let Some(host) = self.native_host() {
            host.ensure_host_timer();
            // Rate limited to one line in steady state.
            if !host.host_timer_attached() {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "reaper.timer-missing",
                    format_args!(
                        "[reaper-host] the host timer is not attached; host calls run on the view thread and may wait up to 250 ms each"
                    ),
                );
            }
        }
        self.heal_stale_inventory_stamp();
        // T23: the view timer is the only tick left when the host stops calling back.
        self.request_settle_if_overdue();
        self.refresh_host_transport_inner(true);
        // Trailing point of the coalescing window: a batch paste collapses into one enumeration.
        self.service_structure_settle();
        // The only render-retry tick (see `service_render_retries`).
        if let Ok(document) = self.editor_document() {
            document.service_render_retries();
        }
        // The reading's only exit (the chains above have early exits); last, it reads their output.
        self.publish_host_audio_status();
        // Undo-log tick: the host undo cursor is only readable on the host thread.
        if let Some(host) = self.native_host() {
            if let Ok(document) = self.editor_document() {
                document.service_param_history(&host);
            }
        }
    }

    /// Heartbeat of non-leader instances: samples only this instance's bypass state (750 ms).
    pub(crate) fn refresh_playback_facts_tick(&self) {
        const INTERVAL_MS: u64 = 750;
        // Audio-thread readings land here (`report_capture_passes`), before the bypass throttle.
        self.report_capture_passes();
        if self.host_bypass_sample_age_ms() < INTERVAL_MS {
            return;
        }
        self.poll_host_bypass();
    }

    /// T23: raises that the host stopped settling (two document atomics; the ARA controller settles
    /// at its next callback). `try_lock`: the audio thread may call it.
    pub(crate) fn request_settle_if_overdue(&self) {
        let Ok(slot) = self.document.try_lock() else {
            return;
        };
        // Audio thread: check the strong count first; if this `Weak` is the last reference,
        // dropping would run the `DocumentSession` destructor here, so give up for this block.
        let alive = slot.as_ref().is_some_and(|weak| weak.strong_count() > 1);
        let document = if alive {
            slot.as_ref().and_then(std::sync::Weak::upgrade)
        } else {
            None
        };
        drop(slot);
        let Some(document) = document else {
            return;
        };
        document.request_settle_if_overdue();
    }

    /// Clears the sample time when older than `STALE_SAMPLE_GRACE`; takes no `host_query_stamp`.
    pub(super) fn heal_stale_inventory_stamp(&self) {
        let Ok(document) = self.editor_document() else {
            return;
        };
        let stale = document
            .ui_inventory_sampled_at
            .lock_or_recover()
            .is_none_or(|at| at.elapsed() >= STALE_SAMPLE_GRACE);
        if stale {
            *document.ui_inventory_sampled_at.lock_or_recover() = None;
        }
    }

    pub(super) fn refresh_host_transport_inner(&self, throttled: bool) {
        // Clock publishing is not gated by the geometry stamp (else the editor cursor freezes).
        // `throttled` marks a periodic tick (never waits for the transaction).
        let stamp = match if throttled {
            self.try_host_query_stamp()
        } else {
            self.host_query_stamp()
        } {
            Ok(stamp) => Some(stamp),
            Err(error) if error == HOST_QUERY_BUSY => return,
            Err(_) => None,
        };
        let host = self.native_host();
        if let Some(host) = host {
            // Without a stamp the clock is needed most: sample directly (a read-only query).
            let authorized = stamp
                .as_ref()
                .is_some_and(|stamp| self.host_query_authorized(stamp));
            if stamp.is_none() || authorized {
                // The closure must really ask for authorization, with atomic reads only.
                let allowed = || match &stamp {
                    None => true,
                    // Three document criteria via `sample_allowed`; assignment version is the 4th.
                    Some(stamp) => {
                        self.assignment_revision() == stamp.assignment
                            && sample_allowed(
                                Some((stamp.model, stamp.scope)),
                                Some((
                                    stamp.document.is_alive(),
                                    stamp.document.revision.load(Ordering::Acquire),
                                    stamp.document.scope_revision.load(Ordering::Acquire),
                                )),
                            )
                    }
                };
                match host.sample(allowed) {
                    Ok((position, playing)) => {
                        // `host_clock` (not `self.clock`) keeps a single source of the value.
                        if let Some(clock) = self.host_clock() {
                            clock.publish_host(position, playing);
                        }
                    }
                    Err(error) => {
                        if let Some(clock) = self.host_clock() {
                            clock.note_sample_failure(&error);
                        }
                    }
                }
            }
        }
        let Some(stamp) = stamp else {
            return;
        };
        if !self.host_query_authorized(&stamp) {
            return;
        }
        // Foreground resume does not depend on `setActive`: a stale sample forces enumeration.
        let stale_sample = stamp
            .document
            .ui_inventory_sampled_at
            .lock_or_recover()
            .is_none_or(|at| at.elapsed() >= STALE_SAMPLE_GRACE);
        if stale_sample {
            *stamp.document.ui_inventory_sampled_at.lock_or_recover() = None;
        }
        if throttled && !stale_sample {
            let mut last = self.last_enumeration.lock_or_recover();
            let now = std::time::Instant::now();
            if last.is_some_and(|last| now.duration_since(last) < self.enumeration_interval()) {
                return;
            }
            *last = Some(now);
        } else if throttled {
            *self.last_enumeration.lock_or_recover() = Some(std::time::Instant::now());
        }
        self.refresh_host_geometry();
        // An editor-only instance owns no take; the project GUI drives the read-only capture of the
        // hidden playback instances (live leases of this document only).
        for owner in stamp.document.renderer_owners() {
            if !self.host_query_authorized(&stamp) {
                break;
            }
            if owner.renders_playback() && !std::ptr::eq(self, Arc::as_ptr(&owner)) {
                owner.refresh_host_geometry();
            }
        }
        // Write-back paths (`throttled == false`) bypass the failure backoff (still single-flight).
        self.refresh_ui_inventory_inner(!throttled);
        // The inventory is an assembly input (see `DocumentSession::assembly_dirty`).
        stamp.document.flush_pending_assembly();
    }
    /// Refreshes the GUI inventory by generation: synchronous entry for write-back paths and tests
    /// (ignores failure backoff, stays single-flight).
    pub(crate) fn refresh_ui_inventory(&self) {
        self.refresh_ui_inventory_inner(false);
    }

    /// Registers a structural host change without doing work (ARA callbacks run on the host).
    pub(crate) fn mark_structure_change(&self, change: crate::render::document::StructureChange) {
        if let Ok(document) = self.editor_document() {
            document.note_structure_change(change);
        }
    }

    pub(crate) fn mark_inventory_dirty(&self) {
        self.mark_structure_change(crate::render::document::StructureChange::Inventory);
    }

    /// Leader tick: when the gate is due, settles once (enumerate, rebind, assemble, readout).
    pub(crate) fn service_structure_settle(&self) -> bool {
        let Ok(document) = self.editor_document() else {
            return false;
        };
        let Some(request) = document.structure.due() else {
            return false;
        };
        let started = std::time::Instant::now();
        let published_before = document.ui_tracks_stamp.load(Ordering::Acquire);
        let presentation_before = document.presentation_revision.load(Ordering::Acquire);
        self.refresh_ui_inventory_inner(false);
        document.flush_pending_assembly();
        // WP-6: batch `setActive` only registered resync requests; merge them into one.
        if document.take_host_resync_pending() {
            document.notify_render_input_changed(
                crate::render::extension::RenderDirtyReason::HostResync,
            );
        }
        // One reading: how many requests this storm merged and how many real rebuilds.
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Debug,
            "ara.settle",
            format_args!(
                "[settle] merged={} reasons={} waited_ms={} starved={} elapsed_ms={} published={} rebuilt={}",
                document.structure.last_merged(),
                document.structure.last_reasons(),
                request.waited_ms,
                request.starved,
                started.elapsed().as_millis(),
                document.ui_tracks_stamp.load(Ordering::Acquire) != published_before,
                document.presentation_revision.load(Ordering::Acquire) != presentation_before,
            ),
        );
        true
    }

    fn refresh_ui_inventory_inner(&self, force: bool) {
        let Ok(stamp) = self.host_query_stamp() else {
            return;
        };
        // Single-flight: one enumeration covers all owners' scopes; latecomers reuse the result.
        let Some(mut lease) = stamp.document.structure.begin() else {
            return;
        };
        // Backoff: no retry within 250 ms-2 s after an aborted round.
        if !force && stamp.document.structure.blocked() {
            return;
        }
        // Completeness: false only when enumeration really starts, true only on success.
        let Some(host) = self.native_host() else {
            // No native extension: an ARA-only host (a normal mode). The ARA model still provides
            // stretch and content fades, so register those render facts.
            self.refresh_ara_render_facts(&stamp);
            return;
        };
        let allowed = || self.host_query_authorized(&stamp);
        let Ok(change) = host.geometry_revision(allowed) else {
            return;
        };
        let token = (change, stamp.model, stamp.scope);
        // Early exit only if the token is equal and the last full sample is younger than
        // `FACTS_REFRESH_INTERVAL` (take/item facts may not advance the change count).
        let fresh = stamp
            .document
            .ui_inventory_sampled_at
            .lock_or_recover()
            .is_some_and(|at| at.elapsed() < FACTS_REFRESH_INTERVAL);
        let stored = *stamp.document.ui_inventory_stamp.lock_or_recover();
        if self.host_query_authorized(&stamp) && fresh && stored == Some(token) {
            // WP-6: "nothing was done this round" must be readable too.
            hifishifter_kernel::log_limiter::emit_on_change(
                log::Level::Debug,
                "ara.enumeration.reused",
                (stamp.model, stamp.scope),
                || {
                    format!(
                        "[ara] enumeration: round=0 items=0 owners_served=0 reused=1 \
                         (model={} scope={})",
                        stamp.model, stamp.scope
                    )
                },
            );
            return;
        }
        // A forced re-sample with nothing changed must have no side effects.
        let token_changed = stored != Some(token);
        // Enumeration starts here: only now does "inventory incomplete" hold.
        stamp
            .document
            .inventory_incomplete
            .store(true, Ordering::Release);
        let mut tracks = std::collections::BTreeMap::new();
        let mut seen = std::collections::BTreeSet::new();
        // Host track identities published last round: a track may only learn an unoccupied id
        // (siblings in one folder share a parameter root).
        let known_owner: std::collections::HashMap<String, (String, Option<String>)> = stamp
            .document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks)
            .iter()
            .map(|(guid, track)| (track.id.clone(), (guid.clone(), track.parent_guid.clone())))
            .collect();
        // Diagnostic counts: how many items claimed a region (the rest are source-less).
        let mut item_count = 0usize;
        let mut claimed_items = 0usize;
        // Number of per-owner `ui_scope` calls this round (WP-6 cost reading).
        let mut owners_served = 0usize;
        // The only exit that voids the whole round (I11, see the loop below).
        let mut aborted: Option<String> = None;
        // `I_FOLDERDEPTH` of this instance's track (`None` if unreadable). Bound geometry is read
        // once per enumeration into an item -> region key table (first owner wins).
        let bound_items: std::collections::HashMap<String, u64> = {
            let mut map: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
            for candidate in stamp.document.renderer_owners() {
                if !allowed() {
                    return;
                }
                for bound in candidate.host_geometries_locked(&stamp.document) {
                    map.entry(bound.geometry.item_id.clone())
                        .or_insert(bound.region_key);
                }
            }
            map
        };
        let mut fx_folder_depth: Option<i32> = None;
        for owner in stamp.document.renderer_owners() {
            if !allowed() {
                return;
            }
            let Some(host) = owner.native_host() else {
                continue;
            };
            let own_allowed = || {
                allowed()
                    && !owner.is_closed()
                    && owner
                        .editor_document()
                        .is_ok_and(|doc| Arc::ptr_eq(&doc, &stamp.document))
            };
            let Ok(parent) = host.direct_track_target(&own_allowed) else {
                continue;
            };
            // Single-value read of this instance's track; before the `seen` dedup.
            if std::ptr::eq(self, Arc::as_ptr(&owner)) {
                fx_folder_depth = parent.folder_depth(&own_allowed).ok();
            }
            // A parent already enumerated implies its descendants (take FX excepted: merged below).
            if !owner.host_placement().is_take_fx() && seen.contains(parent.inventory_guid()) {
                continue;
            }
            // FX on a folder track: enumerate the folder with its descendants (ARA has no folders).
            let adopted = stamp.document.adopted_track_ids();
            // Placement is evaluated first. Only a closed instance counts as "no inventory"; any
            // other failure makes this round untrustworthy (I11).
            if owner.is_closed() {
                continue;
            }
            owners_served += 1;
            let scope = match host.ui_scope(&own_allowed, &adopted) {
                Ok(scope) => scope,
                Err(reason) => {
                    aborted = Some(reason);
                    break;
                }
            };
            // I11: an incomplete enumeration voids the whole round (publish nothing, bump nothing).
            if !scope.complete {
                aborted = Some(scope.reason.unwrap_or_else(|| "unknown reason".to_owned()));
                break;
            }
            let own_tracks = scope.tracks;
            // Take FX skips per-track dedup and must not register in `seen`; merges by `item_id`.
            let take_fx = owner.host_placement().is_take_fx();
            for mut track in own_tracks {
                if !take_fx && !seen.insert(track.guid.clone()) {
                    continue;
                }
                // Lock order per `document.rs`: `timeline`(2) before `clip_ids`(4).
                let timeline = stamp
                    .document
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                let ids = stamp.document.clip_ids.lock_or_recover();

                // Model identity this track can learn: the first item bound by a region decides.
                let mut learned: Option<String> = None;
                let mut claimed_here = 0_usize;
                for item in &track.items {
                    let Some(region_key) = bound_items.get(&item.geometry.item_id) else {
                        continue;
                    };
                    claimed_here += 1;
                    if learned.is_none() {
                        if let Some(id) = ids.get(region_key) {
                            if let Some(clip) = timeline
                                .as_ref()
                                .and_then(|t| t.clips.iter().find(|c| &c.id == id))
                            {
                                learned = Some(clip.track_id.clone());
                            }
                        }
                    }
                }
                claimed_items += claimed_here;
                drop(timeline);
                drop(ids);
                // Identity is learned once and never stolen (else two host tracks fold into one).
                if track.id.starts_with("host-track-") {
                    let previous = stamp
                        .document
                        .ui_tracks
                        .lock_or_recover_ranked(sync::LockRank::UiTracks)
                        .get(&track.guid)
                        .map(|old| old.id.clone());
                    let own_guid = track.guid.clone();
                    let own_parent = track.parent_guid.clone();
                    let taken_by_other = |id: &str| {
                        known_owner.get(id).is_some_and(|(guid, parent)| {
                            guid != &own_guid && !(parent.is_some() && parent == &own_parent)
                        })
                    };
                    let next = match previous {
                        Some(id) if !id.starts_with("host-track-") => id,
                        _ => learned
                            .filter(|id| !taken_by_other(id))
                            .unwrap_or_else(|| track.id.clone()),
                    };
                    track.id = next;
                }
                // Merge by GUID, not overwrite: take FX instances share a track, items differ.
                match tracks.entry(track.guid.clone()) {
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        item_count += track.items.len();
                        slot.insert(track);
                    }
                    std::collections::btree_map::Entry::Occupied(mut slot) => {
                        let existing = slot.get_mut();
                        for item in track.items {
                            let known = existing
                                .items
                                .iter_mut()
                                .find(|known| known.geometry.item_id == item.geometry.item_id);
                            match known {
                                // Same item from two instance kinds: keep the take-FX entry.
                                Some(slot) => {
                                    if item.bound_take.is_some() && slot.bound_take.is_none() {
                                        *slot = item;
                                    }
                                }
                                None => {
                                    existing.items.push(item);
                                    item_count += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        // I11: an incomplete enumeration voids the whole round (see the design notes).
        if let Some(reason) = aborted {
            stamp
                .document
                .inventory_incomplete
                .store(true, Ordering::Release);
            // Hand over to the scheduler's 250 ms - 2 s backoff; it keeps `dirty`.
            lease.abort();
            let failures = stamp.document.structure.failures();
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.inventory.aborted",
                format_args!(
                    "[ara] the host inventory enumeration was incomplete ({reason}, consecutive={failures}); \
                     the previously published inventory is kept instead of replacing it with a partial one, \
                     and the retry backs off instead of running on the next tick"
                ),
            );
            return;
        }
        // No classification here (`publish_host_audio_status` runs per tick); record folder depth.
        *self.host_folder_depth.lock_or_recover() = fx_folder_depth;
        if !allowed() || host.geometry_revision(allowed).ok() != Some(change) {
            return;
        }
        // Sample render-relevant host facts (native: direction / loop source / channel mode; ARA:
        // stretch / fades) with the `project_host_take_facts_locked` criterion; own fields only.
        let facts: Vec<(String, bool, bool, i32)> = tracks
            .values()
            .flat_map(|track| {
                track.items.iter().map(|item| {
                    let active = item.takes.iter().find(|take| take.active);
                    let geometry = active.map(|take| &take.geometry).unwrap_or(&item.geometry);
                    (
                        item.geometry.item_id.clone(),
                        active.is_some_and(|take| take.reversed),
                        geometry.loop_source,
                        geometry.channel_mode,
                    )
                })
            })
            .collect();
        // The three ARA fields use another field group; the two merges never overwrite each other.
        let ara_facts: Vec<(String, bool, bool, bool)> = {
            let regions = stamp.document.regions.lock_or_recover();
            let items = stamp.document.region_items_snapshot();
            items
                .iter()
                .filter_map(|(key, item_id)| {
                    let region = regions.get(key)?;
                    Some((
                        item_id.clone(),
                        region.is_timestretch_enabled,
                        region.has_content_based_fade_at_head,
                        region.has_content_based_fade_at_tail,
                    ))
                })
                .collect()
        };
        let Some(_transaction) = stamp.document.host_query_transaction() else {
            return;
        };
        if self.is_closed()
            || !stamp.document.is_alive()
            || stamp.document.revision.load(Ordering::Acquire) != stamp.model
            || stamp.document.scope_revision.load(Ordering::Acquire) != stamp.scope
        {
            return;
        }
        // The only path for "host changed, re-render at once": a changed render fact advances
        // `render_epoch`; notify after the transaction. Convergence scope: keys this writer owns.
        let owned: std::collections::BTreeSet<String> = facts
            .iter()
            .map(|(identity, _, _, _)| identity.clone())
            .chain(
                stamp
                    .document
                    .region_items
                    .lock_or_recover_ranked(sync::LockRank::RegionItems)
                    .values()
                    .cloned(),
            )
            .collect();
        let facts_changed = {
            let mut previous = stamp.document.render_facts.lock_or_recover();
            let native_changed = previous.merge_native_fields(facts, Some(&owned));
            let ara_changed = previous.merge_ara_fields(ara_facts, None);
            native_changed || ara_changed
        };
        // Forced re-sample with nothing changed: only refresh the sample time.
        if !token_changed && !facts_changed {
            *stamp.document.ui_inventory_sampled_at.lock_or_recover() =
                Some(std::time::Instant::now());
            lease.complete();
            return;
        }
        // A moved token is only a hint (selection, zoom, cursor); equal content just records it.
        if !facts_changed
            && crate::host::reaper::inventory_content_matches(
                &stamp.document.ui_tracks_snapshot(),
                &tracks,
            )
        {
            *stamp.document.ui_inventory_stamp.lock_or_recover() = Some(token);
            *stamp.document.ui_inventory_sampled_at.lock_or_recover() =
                Some(std::time::Instant::now());
            // Enumeration completed and matches the published inventory: absence evidence holds.
            stamp
                .document
                .inventory_incomplete
                .store(false, Ordering::Release);
            lease.complete();
            return;
        }
        stamp
            .document
            .ui_known_tracks
            .lock_or_recover()
            .extend(tracks.values().map(|track| track.id.clone()));
        *stamp
            .document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks) = Arc::new(tracks);
        // Generation of assembly input B (see `DocumentSession::assembly_consumed`).
        stamp
            .document
            .ui_tracks_stamp
            .fetch_add(1, Ordering::AcqRel);
        *stamp.document.ui_inventory_stamp.lock_or_recover() = Some(token);
        // Full sample done: the fallback re-samples after `FACTS_REFRESH_INTERVAL`.
        *stamp.document.ui_inventory_sampled_at.lock_or_recover() = Some(std::time::Instant::now());
        stamp
            .document
            .ui_geometry_revision
            .fetch_add(1, Ordering::AcqRel);
        // Only flag the input as changed: callers may hold `clip_ids` (not reentrant), so
        // `flush_pending_assembly` re-assembles later without related locks.
        stamp.document.note_assembly_input_changed();
        // Items not claimed by an ARA region can only appear as source-less placeholders.
        if item_count > 0 {
            let tracks = stamp.document.ui_tracks_snapshot().len();
            // Logged only when the inventory conclusion changes.
            hifishifter_kernel::log_limiter::emit_on_change(
                log::Level::Info,
                "ara.inventory.summary",
                (tracks, item_count, claimed_items),
                || {
                    format!(
                        "[ara] host inventory: {tracks} track(s), {item_count} item(s), {claimed_items} claimed by an assigned region",
                    )
                },
            );
            // WP-6: cost of this round; steady state is 0 (token unchanged) or 1 (leader only).
            hifishifter_kernel::log_limiter::emit_on_change(
                log::Level::Debug,
                "ara.enumeration",
                (item_count, owners_served),
                || {
                    format!(
                        "[ara] enumeration: round=1 items={item_count} owners_served={owners_served} reused=0",
                    )
                },
            );
            // Regression reading: a falling claim ratio means bindings were lost at settle.
            if let Ok(keys) = self.host_assigned_regions(&stamp.document) {
                let assigned = keys.len();
                if assigned > 0 && claimed_items * 10 < assigned * 9 {
                    hifishifter_kernel::log_limiter::emit_limited_key(
                        log::Level::Warn,
                        "ara.inventory.claim-ratio",
                        format_args!(
                            "[ara] only {claimed_items} of {assigned} assigned region(s) are bound to a host item; \
                             the rest can only show up as placeholder clips without source audio"
                        ),
                    );
                }
            }
        }
        // Trigger 3 (inventory/geometry advance): retry the archive merge (archive before graph).
        if let Err(error) = stamp.document.merge_archive_restore_locked() {
            // Rate limited: inventory refresh runs at the view tick rate.
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.archive-merge-inventory",
                format_args!("[ara] archive merge on inventory refresh failed: {error}"),
            );
        }
        stamp
            .document
            .inventory_incomplete
            .store(false, Ordering::Release);
        drop(_transaction);
        // Pure geometry changes must invalidate the render too (position and length matter).
        if facts_changed {
            // Document-level invalidation (epoch + all owners), without `transaction` (no reentry).
            stamp.document.invalidate_render_input();
        } else if token_changed {
            // Only advance the generation: notifying owners posts to the session actor, and this
            // may run on that actor thread (self-deadlock).
            stamp.document.note_render_geometry_changed();
            // Nothing calls `prepare()` periodically: re-arm the auto-render chain (`rearm_render`;
            // it only sets an atomic and `try_send`s a Wake, safe on the actor thread).
            if let Some(editor) = stamp.document.existing_editor_session() {
                // Skip when a render is already queued: its version check recomputes with the
                // new generation, and rearming now could race ahead with stale geometry.
                if !editor.render_pending() {
                    editor.rearm_render();
                }
            }
        }
        // Settled: clear dirty and the failure count, allow the next coalescing window.
        lease.complete();
    }
    /// Render fact source of the ARA-only backend (only fields ARA regions provide, by region key).
    pub(super) fn refresh_ara_render_facts(&self, stamp: &HostQueryStamp) {
        // ARA provides three render facts (time stretch, head/tail content fades); direction,
        // loop source and channel mode are native-only. Facts are merged by item identity: two
        // writers (native editor instance and ARA-only playback instance) share the table, and
        // unreadable native fields keep their previous values. ARA-only hosts replace the whole
        // table because there is no previous native value.
        let region_facts: Vec<(String, bool, bool, bool)> = {
            let regions = stamp.document.regions.lock_or_recover();
            let items = stamp.document.region_items_snapshot();
            let mapped = items
                .iter()
                .filter_map(|(key, item_id)| {
                    let region = regions.get(key)?;
                    Some((
                        item_id.clone(),
                        region.is_timestretch_enabled,
                        region.has_content_based_fade_at_head,
                        region.has_content_based_fade_at_tail,
                    ))
                })
                .collect::<Vec<_>>();
            if !mapped.is_empty() {
                mapped
            } else {
                // ARA-only host (no native inventory): the region key is the only identity.
                regions
                    .iter()
                    .map(|(key, region)| {
                        (
                            format!("ara-region-{key}"),
                            region.is_timestretch_enabled,
                            region.has_content_based_fade_at_head,
                            region.has_content_based_fade_at_tail,
                        )
                    })
                    .collect()
            }
        };
        let Some(_transaction) = stamp.document.host_query_transaction() else {
            return;
        };
        if self.is_closed()
            || !stamp.document.is_alive()
            || stamp.document.revision.load(Ordering::Acquire) != stamp.model
            || stamp.document.scope_revision.load(Ordering::Acquire) != stamp.scope
        {
            return;
        }
        // Two key spaces converge separately: item identities are shared with the native writer
        // (upsert only); `ara-region-*` keys are exclusive and converge to this round's set.
        let own_keyspace: Option<std::collections::BTreeSet<String>> = region_facts
            .first()
            .filter(|(identity, _, _, _)| identity.starts_with("ara-region-"))
            .map(|_| {
                region_facts
                    .iter()
                    .map(|(identity, _, _, _)| identity.clone())
                    .collect()
            });
        // `merge_ara_fields`, not a whole-entry merge: native-only fields keep their true values
        // (see `RenderItemFacts`).
        let changed = {
            let mut previous = stamp.document.render_facts.lock_or_recover();
            previous.merge_ara_fields(region_facts, own_keyspace.as_ref())
        };
        drop(_transaction);
        if changed {
            stamp.document.invalidate_render_input();
        }
    }
    /// The document settled once: only records a generation (`fetch_max` keeps it monotonic).
    pub(crate) fn note_document_generation(&self, generation: u64) {
        self.pending_generation
            .fetch_max(generation, std::sync::atomic::Ordering::AcqRel);
    }

    /// Refreshes this instance's share if the document settled since the last refresh (own worker
    /// only: real host calls). `refreshed_generation` advances first so a failure never spins.
    pub(crate) fn refresh_if_generation_changed(&self) -> bool {
        let pending = self
            .pending_generation
            .load(std::sync::atomic::Ordering::Acquire);
        if pending == 0
            || pending
                <= self
                    .refreshed_generation
                    .load(std::sync::atomic::Ordering::Acquire)
        {
            return false;
        }
        self.refreshed_generation
            .store(pending, std::sync::atomic::Ordering::Release);
        self.refresh_host_state_for_model();
        true
    }

    /// Collects metadata separately so hidden instances do not each write the project clock.
    pub(crate) fn refresh_host_state_for_model(&self) {
        self.refresh_host_geometry();
        // A settle means the user just finished editing: the bypass reading must be fresh, or
        // `prepare` queues a whole neural synthesis for a bypassed instance. With the window
        // closed the UI timer does not run, so this is the only sampling point.
        self.sample_host_bypass();
        // Pending assembly needs a tick other than the view timer (not running with the window
        // closed, yet rendering consumes the assembly result). `flush` returns at once when not
        // dirty. No inventory refresh here: `remap_and_log` already does one per owner.
        if let Ok(document) = self.editor_document() {
            document.flush_pending_assembly();
        }
    }
    pub(super) fn refresh_host_geometry(&self) {
        let Ok(stamp) = self.host_query_stamp() else {
            return;
        };
        let host = self.native_host();
        // Without a native extension nothing can be written (`region_items` has its only writer
        // here), so return early instead of walking a doomed path every UI tick.
        if host.is_none() {
            return;
        }
        let authorized = || self.host_query_authorized(&stamp);
        // Re-evaluate placement on every refresh (candidates, write-back target and bypass chain
        // depend on it; a reused processor may move when a project is reopened).
        if let Some(host) = host.as_ref() {
            let ranges = Self::assigned_region_ranges(&stamp.document, &stamp.keys);
            host.resolve_placement(&ranges, &authorized);
        }
        let before = host
            .as_ref()
            .and_then(|host| host.geometry_revision(authorized).ok());
        if !authorized() {
            return;
        }
        let unchanged = before.is_some()
            && self
                .host_geometry
                .lock_or_recover()
                .as_ref()
                .is_some_and(|cached| {
                    cached.model == stamp.model
                        && cached.scope == stamp.scope
                        && cached.change == before
                        && cached.value.is_ok()
                });
        if unchanged {
            let after = host
                .as_ref()
                .and_then(|host| host.geometry_revision(authorized).ok());
            if before == after && authorized() {
                return;
            }
        }
        if !authorized() {
            return;
        }
        // One region: strong-identity path (direct parent take). Several regions (FX on a folder
        // track) have no direct parent and match by geometry.
        let mut geometry = if stamp.keys.len() == 1 {
            self.host_geometry().map(|bound| vec![bound])
        } else {
            self.host_geometries()
        };
        let after = host
            .as_ref()
            .and_then(|host| host.geometry_revision(authorized).ok());
        if geometry.is_ok() && (before.is_none() || before != after) {
            geometry = Err("host project changed during cached geometry refresh".into());
        }
        // Update the backoff tier from the solve result (see `enumeration_interval`), before the
        // cache transaction; `after` is the host geometry generation at the end of the attempt.
        self.note_geometry_outcome(&geometry, after);
        // Record only successful solves: a failure carries no verdict, and recording "solved, 0"
        // would turn load-window jitter into a geometry mismatch.
        if let Ok(ref solved) = geometry {
            stamp
                .document
                .note_binding_solve(stamp.keys.len(), solved.len());
        }
        let Some(_transaction) = stamp.document.host_query_transaction() else {
            return;
        };
        let mut prepare_fades = false;
        if !self.is_closed()
            && stamp.document.is_alive()
            && stamp.document.revision.load(Ordering::Acquire) == stamp.model
            && stamp.document.scope_revision.load(Ordering::Acquire) == stamp.scope
        {
            let mut cached = self.host_geometry.lock_or_recover();
            // Model/scope changes are document-level facts; the rest is reported only by the
            // instance that observed it (see `note_document_geometry_changed`).
            let document_level = cached
                .as_ref()
                .is_none_or(|old| old.model != stamp.model || old.scope != stamp.scope);
            let changed = cached.as_ref().is_none_or(|old| {
                old.model != stamp.model || old.scope != stamp.scope || old.value != geometry
            });
            let delegated = stamp.keys.iter().any(|key| {
                stamp
                    .document
                    .regions
                    .lock_or_recover()
                    .get(key)
                    .is_some_and(|region| {
                        region.has_content_based_fade_at_head
                            || region.has_content_based_fade_at_tail
                    })
            });
            if delegated && changed && geometry.is_ok() {
                // Compare the whole fade input set (lengths, shapes, curvature axes), not just
                // the four lengths.
                let fade_inputs = |value: &[crate::host::geometry::BoundHostGeometry]| {
                    value
                        .iter()
                        .flat_map(|entry| {
                            let g = &entry.geometry;
                            [
                                g.fade_in_sec,
                                g.fade_out_sec,
                                g.auto_fade_in_sec,
                                g.auto_fade_out_sec,
                                g.fade_in_shape,
                                g.fade_out_shape,
                                g.fade_in_dir,
                                g.fade_out_dir,
                                g.fade_in_dir_new,
                                g.fade_out_dir_new,
                                g.fade_in_dir2_new,
                                g.fade_out_dir2_new,
                            ]
                        })
                        .collect::<Vec<_>>()
                };
                prepare_fades = cached
                    .as_ref()
                    .and_then(|old| old.value.as_ref().ok())
                    .is_none_or(|old| fade_inputs(old) != fade_inputs(geometry.as_ref().unwrap()));
                // `prepare_fades` only records "render input changed"; the epoch advance and the
                // owner notification happen in `invalidate_render_input()` below.
            }
            // Gating is per instance: one region equals that item's mute; several regions are
            // muted only when all bound items are (per-item gating needs render-path support).
            // Not debounced: "muted means silent" is a basic contract, so follow the host reading.
            self.host_item_muted.store(
                geometry
                    .as_ref()
                    .is_ok_and(|bound| !bound.is_empty() && bound.iter().all(|e| e.geometry.muted)),
                Ordering::Release,
            );
            if let Ok(bound) = &geometry {
                // Reclaim by the live region set, not this round's `bound`: `bound` is only this
                // instance's subset, and retaining by it would delete sibling instances' edges.
                let live: std::collections::BTreeSet<u64> = stamp
                    .document
                    .regions
                    .lock_or_recover()
                    .keys()
                    .copied()
                    .collect();
                let mut items_guard = stamp
                    .document
                    .region_items
                    .lock_or_recover_ranked(sync::LockRank::RegionItems);
                let items = Arc::make_mut(&mut *items_guard);
                items.retain(|key, _| live.contains(key));
                // T22: authorization records have a second writer here (the table must not stay
                // empty when `remap_and_log` cannot run); entries are added with `or_insert`, only
                // when absent, so `take_switched` can still be detected. Lock order:
                // `region_items` -> `authorized_takes` -> `authorized_sources` (as `document.rs`).
                let mut takes = stamp.document.authorized_takes.lock_or_recover();
                let mut sources = stamp.document.authorized_sources.lock_or_recover();
                for entry in bound {
                    let key = entry.region_key;
                    let item = entry.geometry.item_id.clone();
                    takes
                        .entry(key)
                        .or_insert_with(|| entry.geometry.take_id.clone());
                    if let Some(name) = entry.geometry.source_file_name.clone() {
                        sources.entry(key).or_insert(name);
                    }
                    items.insert(key, item);
                }
            }
            *cached = Some(CachedHostGeometry {
                model: stamp.model,
                scope: stamp.scope,
                change: after,
                value: geometry,
            });
            drop(cached);
            if changed {
                if document_level {
                    // Document-level generation advances only on document-level facts, once per
                    // model generation (see `ui_geometry_model`).
                    stamp.document.note_document_geometry_changed(stamp.model);
                } else {
                    stamp.document.note_instance_geometry_changed();
                }
            }
        }
        drop(_transaction);
        if prepare_fades {
            stamp.document.invalidate_render_input();
        }
    }
}

/// Whether a host sample is allowed (pure criterion: no host, no lock).
///
/// `document` = the (revision, scope) stamp at sample start; `now` = current (alive, revision,
/// scope). A pure function so "with a document it must be allowed" is directly assertable.
fn sample_allowed(document: Option<(u64, u64)>, now: Option<(bool, u64, u64)>) -> bool {
    match (document, now) {
        (None, _) => true,
        (Some((revision, scope)), Some((alive, now_revision, now_scope))) => {
            alive && revision == now_revision && scope == now_scope
        }
        (Some(_), None) => false,
    }
}

#[cfg(test)]
mod transport_gate_tests {
    use super::sample_allowed;

    /// Invariant: with a document the sample must be allowed.
    #[test]
    fn a_document_makes_the_host_sample_authorized() {
        assert!(sample_allowed(Some((7, 3)), Some((true, 7, 3))));
    }

    /// The host changed model or scope during the sample: the reading is untrustworthy.
    #[test]
    fn a_gate_that_moved_during_the_sample_is_refused() {
        assert!(!sample_allowed(Some((7, 3)), Some((true, 8, 3))));
        assert!(!sample_allowed(Some((7, 3)), Some((true, 7, 4))));
        assert!(!sample_allowed(Some((7, 3)), Some((false, 7, 3))));
    }

    /// Without a document (Capture / unbound) it is still allowed.
    #[test]
    fn a_sample_without_a_document_is_allowed() {
        assert!(sample_allowed(None, None));
    }
}

#[cfg(test)]
mod host_identity_tests {
    use super::*;

    /// The host self-report is recorded once; an empty name is not a report.
    #[test]
    fn the_host_self_report_is_recorded_once_and_ignores_empty_names() {
        let owner = ExtensionOwner::default();
        assert_eq!(owner.host_self_report(), None);
        owner.note_host_self_report(Some("   "), Some("7.0"));
        assert_eq!(owner.host_self_report(), None, "空名字不算一次自报");
        owner.note_host_self_report(Some(" REAPER "), Some(" 7.0 "));
        owner.note_host_self_report(Some("Other"), Some("9"));
        assert_eq!(
            owner.host_self_report(),
            Some(("REAPER".to_owned(), "7.0".to_owned())),
            "第一次自报生效，后续不覆盖"
        );
    }

    /// A self-reported name must reach `host_app_name`.
    #[test]
    fn a_self_reported_name_reaches_the_host_app_name() {
        let owner = ExtensionOwner::default();
        owner.note_host_self_report(Some("Cubase"), Some("13.0"));
        // The process-level probe is global state; assert only when it has no reading.
        if crate::host_identity::host_application_name().is_none() {
            assert_eq!(owner.host_app_name().as_deref(), Some("Cubase"));
            assert_eq!(owner.host_app_version().as_deref(), Some("13.0"));
        }
    }
}

#[cfg(test)]
mod host_geometry_cache_tests {
    use super::*;

    /// Regression: a host write-back must drop the geometry cache and advance the presentation.
    #[test]
    fn a_host_write_drops_the_geometry_cache_and_advances_the_presentation() {
        let (model, owner, _id) = crate::test_support::fixture();
        let document = model.session();
        let host = crate::host::reaper::MockHost::new();
        host.enable_writer();
        host.clear_markers();
        host.set_value("D_POSITION", 0.);
        host.set_value("D_LENGTH", 4. / 44100.);
        host.set_value("D_PLAYRATE", 1.);
        unsafe {
            owner.bind_host_adapter(host.context());
        }
        owner.refresh_host_transport();
        assert!(
            owner.host_geometry.lock_or_recover().is_some(),
            "夹具前提：一次成功的几何刷新必须留下一份缓存，否则这条用例证明不了“清掉了”"
        );
        let before = document.presentation_revision.load(Ordering::Acquire);
        ExtensionOwner::note_host_write_completed(&document);
        assert!(
            owner.host_geometry.lock_or_recover().is_none(),
            "写回后必须丢掉几何缓存：否则完成门读回的是写前那份几何"
        );
        assert!(
            document.presentation_revision.load(Ordering::Acquire) > before,
            "写回后必须推进呈现代次：否则界面不会重新投影新的 fade/几何"
        );
        document.close();
    }
}
