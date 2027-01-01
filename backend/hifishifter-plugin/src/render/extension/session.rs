//! Session lifecycle, edit targets, persisted-state channel and restore merging.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/session.md
use super::*;
use hifishifter_plugin_core::sync::{self, DOCUMENT_TRANSACTION};

/// Timing reading for one `getState` during a closing undo block (see `encode_state`).
/// RAII, because `encode_state` has many early returns.
struct ClosingGetState {
    started: Option<std::time::Instant>,
}

impl ClosingGetState {
    fn enter() -> Self {
        if !crate::host::reaper::undo_block_is_closing() {
            return Self { started: None };
        }
        crate::host::reaper::note_undo_get_state();
        Self {
            started: Some(std::time::Instant::now()),
        }
    }
}

impl Drop for ClosingGetState {
    fn drop(&mut self) {
        let Some(started) = self.started else {
            return;
        };
        // Debug + rate limited: the host may call once per component when the block closes
        // (the count is answered by the `[undo] host entry` line, see `end_project_undo`).
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Debug,
            "ara.undo.get-state",
            format_args!(
                "[undo] get_state took {}ms inside the closing block",
                started.elapsed().as_millis()
            ),
        );
    }
}

impl ExtensionOwner {
    /// The currently effective edit backend. The stored field cannot distinguish the ARA and
    /// Capture shapes, so "no native extension and no ARA" is resolved to
    /// [`crate::host::adapter::HostBackend::Capture`] via [`Self::mode`]; a native extension
    /// always wins.
    pub(crate) fn host_backend(&self) -> crate::host::adapter::HostBackend {
        let stored = self.host.lock_or_recover().clone();
        if let Some(backend) = stored {
            if backend.native().is_some() {
                return backend;
            }
        }
        match self.mode() {
            InstanceMode::Capture => {
                crate::host::adapter::HostBackend::Capture(crate::host::capture::CaptureHost::new())
            }
            // `Undetermined` with material is Capture: the shape may never settle if the user
            // never opens a window (see `renders`).
            InstanceMode::Undetermined if self.capture.has_material() => {
                crate::host::adapter::HostBackend::Capture(crate::host::capture::CaptureHost::new())
            }
            // Remaining `Undetermined` means "not decided yet" (preparing as ARA is safe, it is
            // the richer shape); `Ara` is this backend anyway.
            InstanceMode::Undetermined | InstanceMode::Ara => {
                crate::host::adapter::HostBackend::from_native(None)
            }
        }
    }
    /// Native host adapter (`None` when unbound). The only place where the generic layer may
    /// take a concrete `NativeHost`; callers must handle `None` explicitly.
    pub fn native_host(&self) -> Option<Arc<crate::host::NativeHost>> {
        self.host
            .lock_or_recover()
            .clone()
            .and_then(|backend| backend.native().cloned())
    }

    /// 尝试用宿主原生 `SetEditCurPos2` 定位编辑光标（不启动播放）。
    ///
    /// 返回 `Ok(true)` = 已定位；`Ok(false)` = 宿主没提供这个入口，调用方应退回
    /// ARA 的 `requestSetPlaybackPosition`。后者在 REAPER 上会把停止态的传输层拉起来
    /// （见 `NativeHost::set_edit_cursor` 的说明）。
    pub(crate) fn seek_edit_cursor_native(&self, position_sec: f64) -> Result<bool, String> {
        let Some(host) = self.native_host() else {
            return Ok(false);
        };
        host.set_edit_cursor(position_sec, &|| !self.is_closed())
    }
    /// The **effective** host capability bits: the single source the frontend reads.
    /// `clip_write` and `undo_stack` are reported separately (see the docs page).
    pub(crate) fn effective_host_capabilities(
        &self,
    ) -> hifishifter_kernel::editor::host::HostCapabilities {
        let mut caps = self.host_backend().capabilities();
        // Capture shape must report capture=true: the frontend shows the recording guide.
        if matches!(self.mode(), InstanceMode::Capture) {
            caps.capture = true;
        }
        if let Some(host) = self.project_history_host() {
            caps.clip_write = host.can_edit_clips();
            caps.split = host.can_split_clips();
            caps.item_clipboard = host.can_clipboard_items();
            caps.media_import = host.can_import_audio();
            caps.track_create = host.can_create_audio_track();
            caps.undo_stack = host.has_project_history();
            // Gain and geometry write-back share the same item/take setters; track volume has
            // no native adapter yet, so it is not claimed here.
            caps.clip_item_gain = host.can_edit_clips();
            caps.clip_take_gain = host.can_edit_clips();
            // These two are structural write-backs (item state chunk / take envelope): the
            // criterion is whether that API set exists, not "can clips be dragged".
            caps.clip_reverse = host.can_reverse_clips();
            caps.take_pitch_bridge = host.can_bridge_take_pitch();
        }
        // Placement is a fact of **this instance** and the override must not erase it: the
        // block above reads "any instance with the history API", possibly a track-FX one. For
        // take FX these three do not hold (imported items/new tracks are not this instance's
        // content, copying an item carries the `<TAKEFX>` block), and exposing an entry that
        // must fail is worse than hiding it.
        if self.host_placement().is_take_fx() {
            caps.media_import = false;
            caps.track_create = false;
            caps.item_clipboard = false;
        }
        caps
    }
    /// The undo-history **authority**: the host's stack when available, otherwise the
    /// plugin-managed one; never `None` (falls back to an honest empty `NullHistory`).
    /// History carrier class (`"host"` / `"local"`), **without creating a session**: the
    /// health probe must answer before any session exists.
    pub(crate) fn history_backend(&self) -> &'static str {
        if self.project_history_host().is_some() {
            "host"
        } else {
            "local"
        }
    }

    pub(crate) fn history_authority(
        self: &Arc<Self>,
    ) -> Arc<dyn crate::host::history::HostHistory> {
        if let Some(host) = self.project_history_host() {
            return Arc::new(crate::host::history::ProjectHistory { host });
        }
        match self.editor_session() {
            Ok(editor) => Arc::new(crate::host::history::LocalHistory {
                editor: Arc::downgrade(&editor),
            }),
            Err(_) => Arc::new(crate::host::history::NullHistory),
        }
    }
    /// An explicitly named track must already have a real assigned item; when unspecified
    /// an empty track only allows this FX's direct parent track.
    pub(crate) fn audio_import_target(
        &self,
        track: Option<&str>,
        authorized: &impl Fn() -> bool,
    ) -> Result<crate::host::HostTrackTarget, String> {
        if let Some(id) = track {
            let document = self.editor_document()?;
            let target = {
                document
                    .ui_tracks
                    .lock_or_recover_ranked(sync::LockRank::UiTracks)
                    .values()
                    .find(|t| t.id == id)
                    .map(|t| t.target.clone())
            };
            if let Some(target) = target {
                return Ok(target);
            }
        }
        if let Some(track) = track {
            let document = self.editor_document()?;
            let clips = {
                let timeline = document
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                timeline
                    .as_ref()
                    .ok_or("host timeline unavailable")?
                    .clips
                    .iter()
                    .filter(|clip| clip.track_id == track)
                    .map(|clip| clip.id.clone())
                    .collect::<Vec<_>>()
            };
            for clip in clips {
                if let Ok(target) = self.host_edit_target(&clip) {
                    return target.import_target(authorized);
                }
            }
            return Err("import track has no directly bound host region".into());
        }
        let host = self.native_host().ok_or("primary host interface missing")?;
        host.direct_track_target(authorized)
    }
    /// Resolves the write target from the single region bound to the real renderer of the
    /// same document; never look up items by name/position/source path.
    pub(crate) fn host_edit_target(
        &self,
        clip_id: &str,
    ) -> Result<crate::host::HostClipTarget, String> {
        self.refresh_ui_inventory();
        let document = self.editor_document()?;
        if let Some(item) = clip_id.strip_prefix("ara-item-") {
            // Take FX: try the strong identity first (`parent(2)` is this instance's take;
            // the inventory may be stale). Accept only the **same** item, else fall back.
            if self.host_placement().is_take_fx() {
                if let Some(host) = self.native_host() {
                    let authorized = || !self.is_closed() && document.is_alive();
                    if let Ok(target) = host.clip_target(authorized) {
                        if target.geometry.item_id == item {
                            return Ok(target);
                        }
                    }
                }
            }
            let target = document
                .ui_tracks
                .lock_or_recover_ranked(sync::LockRank::UiTracks)
                .values()
                .flat_map(|track| &track.items)
                .find(|entry| entry.geometry.item_id == item)
                .map(|entry| entry.target.clone());
            if let Some(target) = target {
                return target.current(&|| {
                    !self.is_closed()
                        && document.is_alive()
                        && self
                            .editor_document()
                            .is_ok_and(|doc| Arc::ptr_eq(&doc, &document))
                });
            }
        }
        let key = {
            let ids = document.clip_ids.lock_or_recover();
            ids.iter()
                .find(|(_, id)| id.as_str() == clip_id)
                .map(|(key, _)| *key)
                .ok_or("unknown ARA clip identity")?
        };
        let mut target = None;
        for owner in document.renderer_owners() {
            if !owner.renders_playback()
                || !owner
                    .assigned_regions()
                    .is_ok_and(|keys| keys.as_slice() == [key])
            {
                continue;
            }
            let stamp = owner.host_query_stamp()?;
            let bound = owner
                .host_geometry()
                .map_err(GeometryFailure::into_message)?;
            if bound.region_key != key {
                return Err("host region binding changed".into());
            }
            let host = owner.native_host().ok_or("host interface missing")?;
            let next = host.clip_target(|| owner.host_query_authorized(&stamp))?;
            if target.is_some() {
                return Err("multiple host writers for one ARA clip".into());
            }
            target = Some(next);
        }
        target.ok_or_else(|| "clip has no unique directly bound host take".into())
    }
    /// Stops the instance worker and releases the host adapter on component termination; do
    /// not call from audio `process`. Document close must use
    /// [`Self::stop_editor_for_document`] (see the docs page).
    pub fn stop_editor(&self) {
        self.stop_editor_inner(false);
    }

    /// Document ended: stop the worker, clear snapshots and per-document caches, **keep** the
    /// host adapter.
    pub(crate) fn stop_editor_for_document(&self) {
        self.stop_editor_inner(true);
    }

    pub(super) fn stop_editor_inner(&self, keep_host: bool) {
        let document = {
            self.document
                .lock_or_recover()
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
        };
        if let Some(document) = document {
            {
                let _transaction = document
                    .transaction
                    .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
                if !self.closed.swap(true, Ordering::AcqRel) {
                    document.scope_revision.fetch_add(1, Ordering::AcqRel);
                }
                self.snapshots.iter().for_each(|snapshot| snapshot.clear());
                self.forget_published();
            }
            // Take the views lock without the document transaction, avoiding reverse waits
            // with enqueue/worker authorization.
            document.revoke_editor_views();
        } else {
            self.closed.store(true, Ordering::Release);
            self.snapshots.iter().for_each(|snapshot| snapshot.clear());
            self.forget_published();
        }
        if !keep_host {
            let host = self.host.lock_or_recover().take();
            drop(host);
        }
        self.host_geometry.lock_or_recover().take();
        self.binding_report.lock_or_recover().take();
        *self.last_enumeration.lock_or_recover() = None;
        self.cancel_preparation();
        // Take it out of the slot: `close()` is final and a closed queue would be hit again on
        // rebind; `ensure_preparation()` builds a new one.
        let worker = self.preparation.lock_or_recover().take();
        if let Some(worker) = worker {
            worker.close();
        }
    }

    /// Resets this instance's **per-document** caches to "not yet bound" (host switched
    /// documents). The host adapter (`host`) is **not** cleared: it belongs to the component.
    pub(super) fn prepare_rebind_from_previous_document(&self) {
        self.snapshots.iter().for_each(|snapshot| snapshot.clear());
        self.raw_tape.clear();
        *self.prepared.lock_or_recover() = None;
        // `prepared` and "published once" are two halves of one fact (see `forget_published`).
        self.forget_published();
        self.reset_restore_report();
        self.binding_report.lock_or_recover().take();
        *self.last_enumeration.lock_or_recover() = None;
        *self.last_failed_revision.lock_or_recover() = None;
        self.enumeration_backoff.store(0, Ordering::Release);
        self.host_item_muted.store(false, Ordering::Release);
        self.playback_covered.store(false, Ordering::Release);
        self.rt_last_emitted_valid.store(false, Ordering::Release);
        self.rt_last_emitted_frames.store(0, Ordering::Release);
        self.trace_wanted.store(false, Ordering::Release);
        self.trace_logged.store(false, Ordering::Release);
        self.render_wanted.store(false, Ordering::Release);
        // Do not clear `pending_restore`: `setState` may precede the ARA bind and belongs to
        // the upcoming document; stale payloads are overwritten by the next successful merge.
        if self.pending_restore.lock_or_recover().is_some() {
            self.note_restore_waiting("waiting for the new document graph");
        }
    }
    /// The snapshot was **really** withdrawn: this version no longer counts as published.
    /// Must be cleared together with `prepared` (see the docs page).
    pub(crate) fn forget_published(&self) {
        self.published_once.store(false, Ordering::Release);
    }

    /// Cancels pending preparation jobs at once when the model is withdrawn; the worker stays
    /// available for later re-authorization.
    pub(crate) fn cancel_preparation(&self) {
        if let Some(worker) = self.preparation() {
            worker.cancel();
        }
    }
    /// Merges the background host preparation state for the GUI; must not report a cold
    /// restore that is still preparing as applied.
    pub(crate) fn preparation_state(&self) -> (bool, Option<String>) {
        if self.is_editor_only() {
            if let Some(document) = self
                .document
                .lock_or_recover()
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
            {
                let states = document
                    .renderer_owners()
                    .into_iter()
                    .filter(|owner| owner.renders_playback())
                    .map(|owner| owner.local_preparation_state())
                    .collect::<Vec<_>>();
                return (
                    states.iter().any(|state| state.0),
                    states.into_iter().find_map(|state| state.1),
                );
            }
        }
        self.local_preparation_state()
    }
    pub(crate) fn local_preparation_state(&self) -> (bool, Option<String>) {
        match self.preparation() {
            // Count the in-flight claim as busy too: between `wake_prepare` and the real
            // `request` the mailbox reads idle. UI/offline waits must be conservative.
            Some(worker) => {
                let (busy, error) = worker.state();
                (busy || self.prepare_inflight.load(Ordering::Acquire), error)
            }
            None => (false, None),
        }
    }
    /// Preparation-state snapshot of the renderer (diagnostics bundle): model/edit epochs,
    /// scope and region count; avoids triggering a full snapshot at export time.
    pub(crate) fn prepared_snapshot(&self) -> Option<serde_json::Value> {
        self.prepared.lock_or_recover().as_ref().map(|version| {
            serde_json::json!({
                "model": version.model,
                "edit": version.edit,
                "epoch": version.epoch,
                "assignment": version.assignment,
                "regions": version.keys.len(),
            })
        })
    }
    /// The revocable playback lease the host gave this ARA document, with the thread it
    /// requires (see `render::document::PlaybackEndpoint`); never searches for a global
    /// REAPER window. The thread is returned too so callers need not guess it.
    pub(crate) fn host_playback(&self) -> Option<crate::render::document::PlaybackEndpoint> {
        self.document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .and_then(|document| document.playback.lock_or_recover().clone())
    }
    /// Ends background services before component release / document close, so no thread runs
    /// plugin code after the DLL unloads. Unbound: component state is stashed; bound: all
    /// processors read the same document's parameter authority.
    // Component-state accessor kept for the unbound path (including test-support shell tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn edit_state(&self) -> Arc<Mutex<crate::state_channel::EditState>> {
        self.document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .map(|document| document.edits.clone())
            .unwrap_or_else(|| self.edits.clone())
    }

    /// Refreshes the whole document after restore/undo of component state; renderers keep
    /// their assignments. Lock-free entry: takes `transaction` itself. Callers that already
    /// hold it must use [`Self::refresh_document_locked`] (`std::sync::Mutex` is not
    /// reentrant; see the docs page).
    pub fn refresh_document(&self) {
        let document = self
            .document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade);
        if let Some(document) = document {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            self.refresh_document_locked(&document);
        }
    }

    /// Locked variant of [`Self::refresh_document`]: the **caller must already hold**
    /// `document.transaction`. The document is passed in so the signature names which
    /// document's lock is held.
    pub(crate) fn refresh_document_locked(&self, document: &super::document::DocumentSession) {
        let owners = document.renderer_owners();
        // Rate limit inside the per-owner loop; shares one bucket with the same reading in
        // `document.rs` / `ara.rs` (three call sites of one thing).
        for owner in &owners {
            if let Err(error) = owner.merge_pending_restore(document) {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.instance-state-unresolved",
                    format_args!("[ara] instance state unresolved: {error}"),
                );
            }
        }
        // Notify only (see `DocumentSession::notify_render_input_changed`): the host handed
        // back state to merge; it is not "recompute all 53 instances now".
        document.notify_render_input_changed(RenderDirtyReason::ModelSettled);
    }

    /// `setState` only stashes this component's restore; it is merged into the shared
    /// authority once the host has assigned regions and the model is ready.
    pub fn restore_state(&self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        // Container decoding is transparent to the legacy format (bare `EditState`): without
        // the magic the whole block is read as legacy. Compatibility is mandatory, or user
        // edits are lost.
        let state = hifishifter_plugin_core::component_state::ComponentState::decode(bytes)?;
        if let Some(manifest) = state.capture.as_deref() {
            match serde_json::from_slice::<serde_json::Value>(manifest) {
                // Manifest failure is only logged: losing PCM must not make the parameter
                // curves unreadable (two independent user assets).
                Ok(value) => {
                    if let Some(origin) = value["eventOriginSamples"].as_i64() {
                        // Component state is a confirmed fact: it may override a tentative
                        // origin; HostClock validates it against the host reading per block.
                        self.note_event_origin(origin, 2);
                    }
                    if let Err(error) = self.capture.restore_manifest(&value) {
                        log::warn!("[capture] manifest restore failed: {error}");
                    }
                }
                Err(error) => log::warn!("[capture] manifest is not valid JSON: {error}"),
            }
        }
        // Capture user curves go to the session, not `pending_restore` (which only serves ARA
        // documents, see `refresh_document`). If the session does not exist yet they are
        // stashed on the owner and redelivered by `capture_session()`.
        if let Some(capture_edits) = state.capture_edits.as_deref() {
            match self.capture_session_if_initialized() {
                Some(session) => {
                    session.stash_serialized_capture_edits(capture_edits)?;
                    session.request_reload();
                }
                None => {
                    *self.pending_capture_edits.lock_or_recover() = Some(capture_edits.to_vec());
                }
            }
        }
        let mut restored = crate::state_channel::EditState::default();
        restored.restore(&state.edits)?;
        // G5: were we inside an edit session on arrival (see `EditState::arrived_in_edit_session`).
        // `document` is hoisted so owner and document locks are not stacked in one statement.
        let document = self
            .document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade);
        restored.arrived_in_edit_session = document
            .as_ref()
            .is_some_and(|document| document.in_edit_session());
        // The component channel is also an external payload: only a cold start or an edit
        // session (undo/redo) may overwrite; repeated focus switches must not overwrite the
        // live authority with old arrays.
        restored.from_archive = true;
        // G5-2: is the host replaying its undo stack. Parameter undo points arrive through
        // `setState`, outside the ARA edit session and the plugin's own undo button. Criteria
        // by provability (see `DocumentSession::authoritative_restore`): 1. the host undo
        // cursor moved back (hardest evidence); 2. the payload differs from the live state.
        // If neither is available, keep the old behavior (fill gaps only); never guess.
        restored.arrived_in_host_replay = document.as_ref().is_some_and(|document| {
            document.authoritative_restore()
                || self.host_replayed_its_undo_stack(document)
                || Self::payload_changes_the_authority(document, &restored)
        });
        if restored.arrived_in_host_replay {
            // Host replay (Ctrl+Z etc.) is authoritative: the host's auto fade is the truth.
            // Invalidate the auto_fade_intent cache, else `model_auto_fades` keeps the last
            // written value (often 0) and undo falls back to step 1's fade-in length.
            for owner in document
                .as_ref()
                .map(|document| document.renderer_owners())
                .unwrap_or_default()
            {
                if let Some(host) = owner.native_host() {
                    host.forget_auto_fade_intents();
                }
            }
            if let Some(host) = self.native_host() {
                host.forget_auto_fade_intents();
            }
        }
        // T-D5: do not requeue a payload already merged (host re-delivering the same save);
        // see [`Self::restore_is_redundant`] for the two criteria.
        let duplicate = Self::restore_is_redundant(
            Self::restore_digest(&restored),
            *self.restore_applied_digest.lock_or_recover(),
            self.has_pending_restore(),
            document.as_ref(),
            || {
                document.as_ref().is_some_and(|document| {
                    Self::payload_changes_the_authority(document, &restored)
                })
            },
        );
        if duplicate {
            // Debug + rate limited, not Info: one undo hits every instance (51 times in the
            // field); this is high-frequency tracing.
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Debug,
                "ara.restore.duplicate",
                format_args!(
                    "[param] persisted state unchanged since the last merge; not replaying it"
                ),
            );
            self.refresh_document();
            return Ok(());
        }
        *self.pending_restore.lock_or_recover() = Some(restored);
        self.reset_restore_budget();
        self.note_restore_pending();
        self.refresh_document();
        Ok(())
    }

    /// A new payload restarts the wait bookkeeping (else the previous payload's spent 10 s
    /// would apply to this one).
    pub(super) fn reset_restore_budget(&self) {
        self.restore_attempts.store(0, Ordering::Relaxed);
        *self.restore_progress.lock_or_recover() = RestoreProgress::default();
        *self.restore_next_attempt.lock_or_recover() = None;
    }
    /// Digest of a payload (T-D5): the same save re-delivered is not replayed. A user-data
    /// digest, not a byte digest of `encode()` (see
    /// [`crate::state_channel::EditState::user_data_digest`]).
    pub(super) fn restore_digest(state: &crate::state_channel::EditState) -> Option<u64> {
        state.user_data_digest()
    }
    /// Whether this payload is already in place, so merging again would give the same result
    /// (T-D5). Two criteria with different scope: document level (another instance just
    /// merged it and the live authority is unchanged, see
    /// [`DocumentSession::payload_already_merged`]) and this instance (it was my last merge,
    /// nothing pending, authority unchanged). `changes_authority` is a closure so the costly
    /// live digest is paid only when needed.
    fn restore_is_redundant(
        digest: Option<u64>,
        applied: Option<u64>,
        has_pending: bool,
        document: Option<&std::sync::Arc<super::document::DocumentSession>>,
        changes_authority: impl FnOnce() -> bool,
    ) -> bool {
        let Some(digest) = digest else {
            // No digest means the live state itself is broken (half-written, over budget);
            // merging once more cannot make it worse, so leave it to the gap-filling path.
            return false;
        };
        if document.is_some_and(|document| document.payload_already_merged(digest)) {
            return true;
        }
        applied == Some(digest) && !has_pending && !changes_authority()
    }
    /// Whether the host **just moved its undo stack back** (this `setState` is a replay).
    /// See `NativeHost::undo_cursor_moved_back`; returns false when unreadable and the
    /// digest criterion takes over.
    fn host_replayed_its_undo_stack(&self, document: &super::document::DocumentSession) -> bool {
        let Some(host) = self.native_host() else {
            return false;
        };
        host.undo_cursor_moved_back(&|| document.is_alive()) == Some(true)
    }
    /// Whether this payload would change the **parameter authority** (curves / parameter
    /// block / track settings). Compares `restore_digest` of both states (persisted form,
    /// display arrays stripped); returns false when no digest can be built.
    fn payload_changes_the_authority(
        document: &super::document::DocumentSession,
        payload: &crate::state_channel::EditState,
    ) -> bool {
        let Some(payload_digest) = Self::restore_digest(payload) else {
            return false;
        };
        let live = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
        Self::restore_digest(&live) != Some(payload_digest)
    }
    /// Shape digest of the host graph: **the only clock of the wait** (T-D3). It hashes
    /// `track_bindings` / `regions` / `region_items`; real deliveries change it, our polling
    /// does not.
    pub(super) fn restore_signature(&self, document: &super::document::DocumentSession) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        {
            let bindings = document.track_bindings.lock_or_recover();
            for (id, members) in bindings.iter() {
                id.hash(&mut hasher);
                members.hash(&mut hasher);
            }
        }
        document.regions.lock_or_recover().len().hash(&mut hasher);
        document
            .region_items
            .lock_or_recover_ranked(sync::LockRank::RegionItems)
            .len()
            .hash(&mut hasher);
        hasher.finish()
    }
    /// Whether an **unmerged** persisted payload (component state or ARA archive) remains.
    /// The save path uses it to tell whether in-memory edits are user data; see
    /// `DocumentSession::has_unmerged_restore`.
    pub(crate) fn has_pending_restore(&self) -> bool {
        self.pending_restore.lock_or_recover().is_some()
    }
    /// Encoded form of the unmerged payload (save-path fallback: hand it back rather than an
    /// empty block).
    pub(crate) fn pending_restore_bytes(&self) -> Option<Vec<u8>> {
        self.pending_restore
            .lock_or_recover()
            .as_ref()
            .and_then(|state| state.encode().ok())
    }
    /// The caller holds the document transaction; the restore candidate set is narrowed by
    /// the host region assignment, never guessed by name/old index. Wraps the inner merge so
    /// the result lands in `restore_status`. T-D3: waiting advances only on host-graph
    /// changes; "not received" is reported once after `RESTORE_WAIT_WINDOW` with an unchanged
    /// signature (see the docs page).
    pub(in crate::render) fn merge_pending_restore(
        &self,
        document: &super::document::DocumentSession,
    ) -> Result<(), String> {
        // Check for a payload first: success `take()`s pending, so "had one on entry, none on
        // exit" is what proves a merge happened.
        if !self.pending_restore.lock_or_recover().is_some() {
            return Ok(());
        }
        // Same user data already in place: consume it and do nothing (see
        // `DocumentSession::last_merged`). It must be **consumed**, else "unmerged payload
        // remains" stays true and the save-path guard stops persisting all new edits.
        // Own statement: in `if let` the guard would live to the end of the block, and the second
        // lock inside would deadlock the host thread.
        let queued_digest = self
            .pending_restore
            .lock_or_recover()
            .as_ref()
            .and_then(Self::restore_digest);
        if let Some(digest) = queued_digest {
            if document.payload_already_merged(digest) {
                *self.pending_restore.lock_or_recover() = None;
                self.reset_restore_budget();
                self.note_restore_applied();
                // Debug + rate limited, as in `restore_state`.
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Debug,
                    "ara.restore.duplicate",
                    format_args!(
                        "[param] the payload is already merged; consumed without a replay"
                    ),
                );
                return Ok(());
            }
        }
        let now = std::time::Instant::now();
        let signature = self.restore_signature(document);
        let (waited, reported, changed) = {
            let mut progress = self.restore_progress.lock_or_recover();
            let changed = progress.signature != signature;
            if progress.since.is_none() || changed {
                progress.signature = signature;
                progress.since = Some(now);
                progress.reported = false;
            }
            (
                now.duration_since(progress.since.unwrap_or(now)),
                progress.reported,
                changed,
            )
        };
        if changed {
            // Host moved: invalidate the backoff and retry at once.
            *self.restore_next_attempt.lock_or_recover() = None;
            *self.restore_pending_reason.lock_or_recover() = None;
        }
        {
            let mut next = self.restore_next_attempt.lock_or_recover();
            if let Some(at) = *next {
                if now < at {
                    return Ok(());
                }
                *next = None;
            }
        }
        self.restore_attempts.fetch_add(1, Ordering::Relaxed);
        // Take the digest before inner: success `take()`s pending.
        let pending_digest = self
            .pending_restore
            .lock_or_recover()
            .as_ref()
            .and_then(Self::restore_digest);
        let result = self.merge_pending_restore_inner(document);
        match &result {
            Ok(()) => {
                if self.pending_restore.lock_or_recover().is_some() {
                    if waited >= RESTORE_WAIT_WINDOW && !reported {
                        let reason = self
                            .restore_pending_reason
                            .lock_or_recover()
                            .clone()
                            .unwrap_or_else(|| "waiting-for-host-model".to_owned());
                        self.note_restore_failed(&format!(
                            "the host graph has not changed for {:.1}s ({reason}); the saved payload is kept and retried every {}s",
                            waited.as_secs_f64(),
                            RESTORE_RETRY_INTERVAL.as_secs()
                        ));
                        self.restore_progress.lock_or_recover().reported = true;
                        *self.restore_next_attempt.lock_or_recover() =
                            Some(now + RESTORE_RETRY_INTERVAL);
                    } else if !reported {
                        // Payload still pending (document not ready / empty track / missing fade
                        // metadata): not a failure, just not closable yet.
                        self.note_restore_pending();
                        if self.restore_pending_reason.lock_or_recover().is_none() {
                            *self.restore_pending_reason.lock_or_recover() =
                                Some("waiting-for-host-model".to_owned());
                        }
                    }
                } else {
                    self.note_restore_applied();
                    // Archive channel reading: when the merge happened (diagnostics).
                    document.note_archive_merged();
                    if let Some(digest) = pending_digest {
                        *self.restore_applied_digest.lock_or_recover() = Some(digest);
                        // Document-level watermark: a second delivery of the same user data
                        // is consumed directly.
                        document.note_payload_merged(digest);
                    }
                    self.reset_restore_budget();
                }
            }
            Err(error) => {
                self.note_restore_failed(error);
                self.restore_progress.lock_or_recover().reported = true;
                *self.restore_next_attempt.lock_or_recover() = Some(now + RESTORE_RETRY_INTERVAL);
            }
        }
        result
    }

    /// T18: whether an identity failure of `reconcile` means "waiting for the host graph to
    /// rebuild" or a real failure. A pure function so the boundaries are unit-testable; it
    /// judges by wording because `reconcile` returns `Result<(), String>`.
    pub(crate) fn classify_restore_identity_error(error: &str) -> RestoreIdentityVerdict {
        // `identit`, not `identity`: the third wording is plural ("identities are ambiguous")
        // and is the shape that most needs continued waiting.
        if error.contains("identit") {
            RestoreIdentityVerdict::AwaitingHostGraph
        } else {
            RestoreIdentityVerdict::Fatal
        }
    }
    pub(super) fn merge_pending_restore_inner(
        &self,
        document: &super::document::DocumentSession,
    ) -> Result<(), String> {
        let mut pending = self.pending_restore.lock_or_recover();
        let Some(saved) = pending.as_ref() else {
            return Ok(());
        };
        if !document.model_settled.load(Ordering::Acquire) {
            self.note_restore_waiting("document-not-ready");
            return Ok(());
        }
        // Check the timeline first: `assigned_timeline` returns "host timeline unavailable"
        // before publication; treating that as failure would show `RestoreUnresolved` during
        // a normal reopen, so classify it as "waiting for the host" with a readable reason.
        if document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .is_none()
        {
            self.note_restore_waiting("host-timeline-not-ready");
            return Ok(());
        }
        let host = self.assigned_timeline(document)?;
        if host.tracks.is_empty() {
            // An empty-track component can still restore private parameter groups; do not
            // borrow a zero-audio scope to restore other tracks' source curves.
            if saved.params.is_empty() && saved.tracks.is_empty() && saved.authority.is_pristine() {
                let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
                edits.groups = saved.groups.clone();
                edits.revision = edits
                    .revision
                    .checked_add(1)
                    .ok_or("edit revision exhausted")?;
                *pending = None;
            } else {
                self.note_restore_waiting("host-timeline-empty");
            }
            return Ok(());
        }
        // Candidates are only the tracks assigned to this instance: component state is a
        // per-instance save. The document-level archive uses
        // `DocumentSession::merge_archive_restore` with all of `track_bindings`.
        let allowed: BTreeSet<_> = host.tracks.iter().map(|t| t.id.clone()).collect();
        let bindings: crate::state_channel::TrackBindings = document
            .track_bindings
            .lock_or_recover()
            .iter()
            .filter(|(id, _)| allowed.contains(*id))
            .map(|(id, identity)| (id.clone(), identity.clone()))
            .collect();
        // The merge core lives on the document: `DocumentSession::merge_restore_locked` is
        // shared by the document archive and per-instance component state, so they cannot drift.
        match document.merge_restore_locked(saved, &host, &bindings)? {
            super::document::RestoreMerge::Merged => {
                *pending = None;
                Ok(())
            }
            super::document::RestoreMerge::Waiting(reason) => {
                self.note_restore_waiting(&reason);
                Ok(())
            }
        }
    }

    /// Re-checks the full host graph before saving; ambiguity or intermediate edit states
    /// must not pose as restorable state.
    ///
    /// Contract: only an invalid caller-supplied state stream may fail; every other problem
    /// (graph not ready, flush timeout, reconcile failure, fade metadata in flight, oversized
    /// payload) degrades to returning the best available payload, since a `getState` failure
    /// is worse than a slightly older snapshot.
    pub fn encode_state(&self) -> Result<Vec<u8>, String> {
        // WP-1 reading: did the host fetch at all. Must be first so every `Undo_EndBlock2`
        // callback counts, including early returns; the closing-block timing is measured by
        // `ClosingGetState` (see the docs page).
        let _closing = ClosingGetState::enter();
        let document = self
            .document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade);
        let (edits, capture_edits) = if let Some(document) = document {
            // A flush failure is not propagated (a long synthesis may be running; a short
            // budget, then encode the current authority). No actor flush while closing an undo
            // block: all in-flight writes are already acknowledged (`finish_if_idle`), and a
            // 200 ms wait would stall the host main thread. Normal saves still flush.
            let closing_undo_block = document.host_undo.is_closing_block();
            if !closing_undo_block {
                if let Err(error) =
                    document.flush_editor_with_budget(std::time::Duration::from_millis(200))
                {
                    log::warn!(
                        "[ara] flush before save failed: {error}; saving the committed state"
                    );
                }
            }
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            if !document.model_settled.load(Ordering::Acquire) {
                // Normal path, not an alarm: at FX creation the host calls `getState` before
                // `setActive`, so every normal load hits "graph not ready" once. Consecutive hits
                // escalate to Warn after the threshold (see the docs page).
                const ESCALATE_AFTER: u32 = 8;
                let seen = self.save_before_ready.fetch_add(1, Ordering::AcqRel) + 1;
                if seen >= ESCALATE_AFTER {
                    hifishifter_kernel::log_limiter::emit_limited_key(
                        log::Level::Warn,
                        "ara.save.not-ready",
                        format_args!(
                            "[ara] {seen} consecutive save(s) arrived before the host graph was ready; \
                             the host keeps receiving the last good snapshot"
                        ),
                    );
                } else {
                    hifishifter_kernel::log_limiter::emit_limited_key(
                        log::Level::Debug,
                        "ara.save.not-ready.early",
                        format_args!(
                            "[ara] save requested before the host graph is ready ({seen}); using the \
                             last good snapshot"
                        ),
                    );
                }
                let edits = self
                    .pending_restore
                    .lock_or_recover()
                    .as_ref()
                    .and_then(|state| state.encode().ok())
                    .or_else(|| document.archive_cache.lock_or_recover().clone())
                    .or_else(|| {
                        document
                            .edits
                            .lock_or_recover_ranked(sync::LockRank::Edits)
                            .encode()
                            .ok()
                    })
                    .unwrap_or_else(default_edit_state_bytes);
                return self.wrap_component_state(edits, None);
            }
            // Graph ready: reset the consecutive counter (only consecutive hits escalate).
            self.save_before_ready.store(0, Ordering::Release);
            if let Err(error) = self.merge_pending_restore(&document) {
                log::warn!("[ara] merge pending restore before save failed: {error}");
            }
            let mut local = {
                let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
                if let Err(error) = edits.reconcile(&document.track_bindings.lock_or_recover()) {
                    log::warn!(
                        "[ara] reconcile before save failed: {error}; saving the unpruned state"
                    );
                }
                edits.clone()
            };
            // Analysis results live in the live timeline's take field while `EditState` is the
            // other save authority; collect once before saving, or this analysis never reaches
            // the next getState / ARA save.
            // The enclosing save already owns `document.transaction`. Re-entering
            // workspace_timeline() would wait forever on that non-recursive mutex.
            // Release the edits guard before projecting the timeline as well.
            let live_timeline = document.workspace_timeline_locked().ok();
            if let Some(timeline) = live_timeline.as_ref() {
                local.capture_take_syllables(timeline);
                local.prune_take_syllables(timeline);
            }
            // While closing an undo block the payload must be the full document-level snapshot:
            // the authority is document-level (shared by all instances) while the payload is
            // per instance, and a view-only instance has no renderer assignment, so pruning
            // would leave an empty undo point. Normal saves still prune per instance (the ARA
            // save contract).
            if closing_undo_block {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Debug,
                    "undo.snapshot.scope",
                    format_args!(
                        "[undo] snapshot scope=document (the host is closing an undo block): \
                         roots={} tracks={} bindings={}",
                        local.params.len(),
                        local.tracks.len(),
                        local.bindings.len()
                    ),
                );
            } else {
                match self.assigned_timeline(&document) {
                    Ok(host) => {
                        let allowed: BTreeSet<_> =
                            host.tracks.iter().map(|t| t.id.clone()).collect();
                        local.params.retain(|id, _| allowed.contains(id));
                        local.param_block_edits.retain(|id, _| allowed.contains(id));
                        local.tracks.retain(|t| allowed.contains(&t.id));
                        let clips = host
                            .clips
                            .iter()
                            .map(|clip| clip.id.clone())
                            .collect::<BTreeSet<_>>();
                        // Curves are pruned by **root track** (authority is root-scoped), so a
                        // component never saves another component's parameters.
                        local.authority.retain_roots(&allowed);
                        // The syllable cache is pruned by clip identity, independent of the
                        // authority's root scope.
                        local.prune_take_syllable_clips(&clips);
                        if !local.fades.is_empty() {
                            let items = document.fade_items_locked(&clips);
                            // Do not fail: keep the whole fade table while metadata is in
                            // flight; restore reconciles per clip identity.
                            if items.is_empty() && !clips.is_empty() {
                                log::warn!(
                                "[ara] fade ownership metadata pending; saving the unpruned fades"
                            );
                            } else {
                                local.fades.retain(|item, _| items.contains(item));
                            }
                        }
                        local.bindings.retain(|id, _| allowed.contains(id));
                    }
                    Err(error) => {
                        log::warn!(
                            "[ara] assigned timeline unavailable during save: {error}; saving the \
                         full state"
                        );
                    }
                }
            }
            // The save carries the analysis baseline cache: not edit truth, but cold-restore
            // rendering needs the original values to offset user curves against the source
            // pitch. The authority still stores explicit edits only.
            for (root, base) in document.baseline_snapshot() {
                if let Some(params) = local.params.get_mut(&root) {
                    params.pitch_orig = base.pitch_orig;
                    params.dyn_orig = base.dyn_orig;
                    params.tension_orig = base.tension_orig;
                    params.pitch_orig_key = base.pitch_key;
                    params.dyn_orig_key = base.dyn_key;
                }
            }
            match local.encode() {
                Ok(bytes) => {
                    *self.last_ara_state.lock_or_recover() = Some(bytes.clone());
                    (bytes, None)
                }
                Err(error) => {
                    log::error!("[ara] state encode failed: {error}; using the last good snapshot");
                    (
                        self.last_ara_state
                            .lock_or_recover()
                            .clone()
                            .unwrap_or_else(default_edit_state_bytes),
                        None,
                    )
                }
            }
        } else if self.bound_once.load(Ordering::Acquire) {
            // Must not fall into the Capture branch: this instance was bound to ARA and its
            // document closed; serializing Capture's never-written `self.edits` would overwrite
            // all user edits with an empty state. Keep the last good payload.
            let edits = self
                .last_ara_state
                .lock_or_recover()
                .clone()
                .or_else(|| {
                    self.pending_restore
                        .lock_or_recover()
                        .as_ref()
                        .and_then(|state| state.encode().ok())
                })
                .unwrap_or_else(default_edit_state_bytes);
            (edits, None)
        } else {
            // Capture: user curves live on the session (`EditorSession::timeline`, see
            // `editor::capture_edits`), not in `self.edits`, which no Capture path writes.
            // `edits` still carries a default `EditState` so `restore_state` can read it back.
            let edits = self
                .pending_restore
                .lock_or_recover()
                .as_ref()
                .and_then(|state| state.encode().ok())
                .or_else(|| {
                    self.edits
                        .lock_or_recover_ranked(sync::LockRank::Edits)
                        .encode()
                        .ok()
                })
                .unwrap_or_else(default_edit_state_bytes);
            let capture_edits = self.capture_edits_for_save();
            (edits, capture_edits)
        };
        self.wrap_component_state(edits, capture_edits)
    }

    /// Saves Capture user edits: live session first, then the restore payload, then the
    /// owner's stash. The order must not be reversed or a save would overwrite fresh curves
    /// with an old archive.
    pub(super) fn capture_edits_for_save(&self) -> Option<Vec<u8>> {
        match self.capture_session_if_initialized() {
            Some(session) => {
                // Not just `is_loaded`: after restore and before the actor's first load the
                // timeline may already be written; that is still the live authority.
                let live = if session.is_loaded() || session.has_live_capture_edits() {
                    if let Err(error) =
                        session.flush_with_budget(std::time::Duration::from_millis(200))
                    {
                        log::warn!(
                            "[capture] flush before save exceeded the budget: {error}; using \
                             the last committed curves"
                        );
                    }
                    match session.serialize_capture_edits() {
                        Ok(bytes) => Some(bytes),
                        Err(error) => {
                            log::error!("[capture] serialize before save failed: {error}");
                            None
                        }
                    }
                } else {
                    None
                };
                live.or_else(|| session.serialize_pending_capture_edits())
            }
            None => self.pending_capture_edits.lock_or_recover().clone(),
        }
    }

    /// Wraps `EditState` bytes and the Capture manifest into component state. The manifest
    /// carries only paths; PCM lives in sidecar files (see `capture::sidecar`).
    pub(super) fn wrap_component_state(
        &self,
        edits: Vec<u8>,
        capture_edits: Option<Vec<u8>>,
    ) -> Result<Vec<u8>, String> {
        let mut capture = self.capture.manifest();
        // The event origin is an instance-level fact and must persist with component state, so
        // an absolute-only host report can still be mapped back to the event timeline.
        if let Some(origin) = self.event_origin_samples() {
            capture["eventOriginSamples"] = serde_json::json!(origin);
        }
        let has_takes = capture["takes"]
            .as_array()
            .is_some_and(|takes| !takes.is_empty());
        // Persist the event origin even without a take.
        let has_capture_meta = has_takes || self.event_origin_samples().is_some();
        // Without Capture data return the bare `EditState` bytes (legacy format, compatible with
        // existing consumers and projects); `decode` accepts both. The asymmetry is intended.
        let capture_edits = capture_edits.filter(|bytes| !bytes.is_empty());
        if !has_capture_meta && capture_edits.is_none() {
            return Ok(edits);
        }
        Ok(hifishifter_plugin_core::component_state::ComponentState {
            edits,
            capture: has_capture_meta.then(|| capture.to_string().into_bytes()),
            capture_edits,
        }
        .encode())
    }
}

#[cfg(test)]
mod restore_identity_tests;
