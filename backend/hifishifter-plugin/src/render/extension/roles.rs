//! Roles, snapshot availability and host transport observation.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/roles.md
use super::*;

/// Validity period of a bypass reading; an expired reading abstains (render as usual).
const BYPASS_VERDICT_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// Monotonic clock in milliseconds. `0` is reserved for "never sampled", so real values
/// start at 1. Stored as milliseconds since process start so it fits an atomic.
fn bypass_clock_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let epoch = EPOCH.get_or_init(std::time::Instant::now);
    epoch.elapsed().as_millis() as u64 + 1
}

/// Converts the millisecond stamp above into "how long ago"; `0` (never) gives `None`.
fn elapsed_since(stamp: u64) -> Option<std::time::Duration> {
    if stamp == 0 {
        return None;
    }
    Some(std::time::Duration::from_millis(
        bypass_clock_ms().saturating_sub(stamp),
    ))
}

impl ExtensionOwner {
    /// Whether this instance outputs the processed result as audio (instead of passing the
    /// host signal through). See [`ExtensionOwner::is_editor_only`]. An unbound instance
    /// (`roles == 0`) is always `false`; `process_outputs_the_snapshot_*` tests rely on it.
    pub(crate) fn renders_playback(&self) -> bool {
        self.is_bound() && !self.is_editor_only()
    }
    /// Number of "re-prepare" notifications this instance received (test builds only; a
    /// test-only reader keeps the `#[cfg(test)]` field private).
    #[cfg(test)]
    pub(crate) fn prepare_request_count(&self) -> u64 {
        self.prepare_requests.load(Ordering::Acquire)
    }
    /// Waits (bounded) for background preparation to drain (test builds only), so a test
    /// does not drop its fixture document while a task is still running.
    #[cfg(test)]
    pub(crate) fn await_preparation_idle(&self, timeout: std::time::Duration) {
        if let Some(worker) = self.preparation() {
            let _ = worker.wait_idle_until(std::time::Instant::now() + timeout);
        }
    }
    /// Current preparation queue (cloned out of the lock; `None` if absent). Returns an
    /// `Arc`, not a guard: callers may block briefly and must not hold the slot lock.
    pub(super) fn preparation(&self) -> Option<Arc<super::preparation::PreparationQueue>> {
        self.preparation.lock_or_recover().clone()
    }

    /// Ensures a **usable** preparation queue exists; a queue already `close()`d is replaced.
    /// Must check `is_closed()`: a dead queue can still sit in the slot after `stop_editor()`.
    pub(super) fn ensure_preparation(&self) {
        let mut slot = self.preparation.lock_or_recover();
        if self.is_closed() {
            return;
        }
        if slot.as_ref().is_some_and(|queue| !queue.is_closed()) {
            return;
        }
        // Rollback valve: `HFS_PREPARE_DEDICATED=1` gives every instance its own thread
        // again instead of the pooled queue.
        let dedicated = std::env::var("HFS_PREPARE_DEDICATED")
            .is_ok_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
        let built = if dedicated {
            super::preparation::PreparationQueue::new_dedicated()
        } else {
            super::preparation::PreparationQueue::new()
        };
        match built {
            Ok(queue) => *slot = Some(Arc::new(queue)),
            Err(error) => {
                // Log only: the binding stays valid; without a queue the snapshot just stays
                // "not ready", which `HostAudioState` already exposes.
                log::warn!("[ara] preparation worker unavailable: {error}");
                *slot = None;
            }
        }
    }

    /// Whether this instance has a role assignment (`roles == 0` means unbound).
    pub(super) fn is_bound(&self) -> bool {
        self.roles.load(Ordering::Acquire) != 0
    }
    /// Whether this instance holds the host-assigned playback role.
    pub(crate) fn has_playback_role(&self) -> bool {
        self.roles.load(Ordering::Acquire) & ExtensionRoles::PLAYBACK_RENDERER.bits() != 0
    }
    /// Bound but **without** the playback role (the old `role == 2`). Kept apart from
    /// `is_editor_only()`, which also requires another playback instance on the document.
    pub(crate) fn is_non_playback(&self) -> bool {
        self.is_bound() && !self.has_playback_role()
    }
    /// Whether the host delegated rendering to **another** instance. Written by
    /// [`super::document::DocumentSession::publish_playback_coverage`].
    pub(crate) fn set_playback_covered(&self, covered: bool) {
        self.playback_covered.store(covered, Ordering::Release);
    }
    /// Whether this instance already has a publishable snapshot. Asked before promotion:
    /// only an instance that has published a snapshot can actually sound. See
    /// [`super::document::DocumentSession::report_playback_ownership`].
    pub(crate) fn has_prepared_snapshot(&self) -> bool {
        self.snapshots.iter().any(|publisher| publisher.is_ready())
    }
    /// Whether the processed publisher is ready for the copy that will **actually be read**
    /// (`snapshots[snapshot_index_for_rate(...)]`, not a fixed `snapshots[0]`; probing the
    /// wrong one yields silence).
    pub(crate) fn processed_snapshot_ready(&self) -> bool {
        let index = self.snapshot_index_for_rate(self.setup_sample_rate());
        self.snapshots[index].is_ready()
    }
    /// Marks this instance as "taking over rendering" (diagnostic counter + log).
    pub(crate) fn promote_to_renderer(&self) {
        self.promoted_to_renderer.fetch_add(1, Ordering::Relaxed);
        log::warn!(
            "[ara] writer {} takes over rendering: no instance on this document holds the \
             playback role (roles={:#x})",
            self.writer_id(),
            self.roles.load(Ordering::Acquire)
        );
    }
    /// Times this instance was rebound to another document after a close (diagnostics and
    /// test assertions, including shell tests under test-support).
    #[cfg(any(test, feature = "test-support"))]
    pub fn rebind_generation_count(&self) -> u64 {
        self.rebind_generation.load(Ordering::Acquire)
    }
    /// Creation sequence number of this instance (smaller = earlier), for diagnostics.
    pub(crate) fn writer_id(&self) -> u64 {
        self.writer_id.load(Ordering::Acquire)
    }
    /// Role bit set of this instance (diagnostics); lets one warning line carry the roles.
    pub(crate) fn roles_bits(&self) -> i32 {
        self.roles.load(Ordering::Acquire)
    }
    /// Records the sample rate (Hz) declared by `setupProcessing`; non-finite or non-positive
    /// values are ignored (stays undeclared).
    pub fn set_setup_sample_rate(&self, rate: f64) {
        let hz = rate.round();
        if hz.is_finite() && hz > 0.0 && hz <= f64::from(i32::MAX) {
            self.setup_sample_rate.store(hz as i32, Ordering::Release);
            // Capture's segment capacity also derives from this rate (a segment is 8
            // seconds). Forwarded here so the declared rate has a single source.
            self.capture.note_project_rate(hz);
        }
    }
    /// Sample rate (Hz) declared by `setupProcessing` (`0` if undeclared).
    pub(crate) fn setup_sample_rate(&self) -> f64 {
        f64::from(self.setup_sample_rate.load(Ordering::Acquire))
    }
    /// Records the speaker arrangements negotiated by `setBusArrangements` (`kMono` = 1 /
    /// `kStereo` = 3), packed as `(inputs << 32) | outputs`.
    pub fn set_bus_arrangements(&self, inputs: u64, outputs: u64) {
        self.bus_arrangement
            .store((inputs << 32) | (outputs & 0xffff_ffff), Ordering::Release);
    }
    /// Negotiated speaker arrangement bitmask (`direction`: `kInput` = 0 / `kOutput` = 1).
    ///
    /// Channel count = set bits (`count_ones`): kMono=1 gives 1, kStereo=3 gives 2, 5.1=63
    /// gives 6. Before negotiation (`0`) it reports the default `kStereo` (3), matching the
    /// 2 channels declared by `component_get_bus_info`.
    pub fn bus_arrangement(&self, direction: i32) -> u64 {
        let packed = self.bus_arrangement.load(Ordering::Acquire);
        if packed == 0 {
            return 3;
        }
        if direction == 0 {
            packed >> 32
        } else {
            packed & 0xffff_ffff
        }
    }
    /// Snapshot publisher index: one for native 44.1k and one for 48k; other rates use the
    /// **best declared native rate**.
    ///
    /// Prefers the `setupProcessing` rate (authoritative) and falls back to `context_rate`.
    /// It does **not** reject by host rate: `copy_block` resamples linearly to the
    /// snapshot's native rate. Order: an integer multiple of a native rate first (no
    /// interpolation error, e.g. 88.2k to 44.1k, 96k to 48k), then the nearest native rate.
    pub(crate) fn snapshot_index_for_rate(&self, context_rate: f64) -> usize {
        let declared = self.setup_sample_rate();
        let rate = if declared > 0.0 {
            declared
        } else {
            context_rate
        };
        if !rate.is_finite() || rate <= 0.0 {
            return 0;
        }
        let integral_multiple = |base: f64| {
            let ratio = rate / base;
            ratio >= 1.0 && (ratio - ratio.round()).abs() <= 1e-6
        };
        if integral_multiple(44100.0) {
            0
        } else if integral_multiple(48000.0) {
            1
        } else if (rate - 44100.0).abs() <= (rate - 48000.0).abs() {
            0
        } else {
            1
        }
    }
    /// Effective host-item mute gate before the final output; unlike the in-editor track
    /// mute it does not guess silence from an all-zero input.
    pub fn host_item_muted(&self) -> bool {
        self.host_item_muted.load(Ordering::Acquire)
    }
    /// Editor-only instances must pass through. An unbound instance is not treated as
    /// editor-only (that would pass through and the snapshot instance would output nothing,
    /// the shape of `process_outputs_the_snapshot_...` in `vst3/audio_boundary_tests`); only
    /// an **explicitly** assigned non-playback role counts.
    pub(crate) fn is_editor_only(&self) -> bool {
        self.is_non_playback() && self.playback_covered.load(Ordering::Acquire)
    }
    /// `process` writes only bounded atomic diagnostics; JSON/logs are read by the actor.
    ///
    /// `playhead_offset` is this block's UI playhead correction (see
    /// `StreamBlock::playhead_offset`): how many frames the fed position leads the host UI
    /// playhead (VEGAS render-cache warm-up window). It applies **only** to the position
    /// written for the UI (`clock.update`); the diagnostic channel (`clock.observe`) keeps
    /// the raw host value.
    pub(crate) fn observe_transport(
        &self,
        context: &crate::block_context::BlockContext,
        mode: i32,
        frames: usize,
        position_trusted: bool,
        playhead_offset: i64,
    ) {
        // Offline pass blocks are render progress, not playback position, and must not drive
        // the cursor. The rule lives here so both formats share it.
        if self.processing_pass_active() {
            return;
        }
        if let Some(clock) = self.clock.get() {
            clock.observe(
                context,
                self.writer_id.load(Ordering::Relaxed),
                self.roles.load(Ordering::Relaxed),
                mode,
            );
            // Only realtime blocks (`mode` 0=realtime / 1=prefetch / 2=offline) may write the
            // position: prefetch runs ahead of the playhead by design (see the docs page).
            if mode == 0 {
                // Record the block length first: it sets the playing-bit lifetime
                // (see `block_playing_ttl_ms`).
                clock.note_block_length(frames, context.sample_rate);
                if position_trusted {
                    // Publish the playhead domain, not the fed domain; settle_seek uses the
                    // corrected value too. The offset is 0 on hosts without a warm-up window.
                    let mut playhead_context = *context;
                    playhead_context.project_time_samples = playhead_context
                        .project_time_samples
                        .saturating_sub(playhead_offset);
                    clock.update(&playhead_context);
                } else {
                    // Insufficient evidence: do not write the position. During
                    // PendingAbsolute the host reports an absolute-domain pre-roll; freeze only.
                    clock.hold_capture();
                }
            } else if mode == 1 {
                // Prefetch only votes on "playing or not": its position is render progress
                // but its kPlaying bit is the same source as realtime blocks.
                clock.observe_prefetch_playing(context.playing);
            }
        }
    }
    /// The SDK allows calling this from the audio thread; records the source, no file I/O.
    pub(crate) fn record_processing_stop(&self) {
        if let Some(clock) = self.clock.get() {
            clock.observe_stop(
                self.writer_id.load(Ordering::Relaxed),
                self.roles.load(Ordering::Relaxed),
            );
            clock.stopped();
        }
    }
    /// The real component is only the authorization entry; the original GUI shares the
    /// document's single actor/history. Capture takes the other branch because
    /// `editor_document()` fails without ARA; both branches yield the same type.
    pub fn editor_session(
        self: &Arc<Self>,
    ) -> Result<Arc<crate::editor::session::EditorSession>, String> {
        let session = if !self.is_bound() && !self.bound_once.load(Ordering::Acquire) {
            // Serve a session even before the shape is settled (see the docs page): a
            // never-bound instance can only serve the UI through the Capture session.
            self.capture_session()?
        } else {
            // Bound then closed is a real "session ended": report the error, do not
            // silently become Capture.
            self.editor_document()?.editor_session()?
        };
        // Whether the host has an undo stack decides where parameter history is booked
        // (see `EditorSession::host_history`).
        session.set_host_history(self.project_history_host().is_some());
        Ok(session)
    }

    /// Capture-mode session, unique per instance (`OnceLock`). Held apart from the ARA
    /// session, which is unique per **document** (see the docs page).
    pub(crate) fn capture_session(
        self: &Arc<Self>,
    ) -> Result<Arc<crate::editor::session::EditorSession>, String> {
        let first = self.capture_session.get().is_none();
        let session = self
            .capture_session
            .get_or_init(|| crate::editor::session::EditorSession::new_capture(self))
            .clone();
        // Redeliver here: `setState` may precede session creation. Taken and cleared, so
        // idempotent; failure is only logged (an unreadable save must not block the UI).
        let session = session?;
        if let Some(bytes) = self.pending_capture_edits.lock_or_recover().take() {
            if let Err(error) = session.stash_serialized_capture_edits(&bytes) {
                log::warn!("[capture] restored edits could not be applied: {error}");
            } else {
                session.request_reload();
            }
        }
        if first {
            // A Capture session became a live target: refresh the Hub lease now.
            crate::mcp::hub::notify_targets_changed();
        }
        Ok(session)
    }

    /// The Capture session if already created; **never** creates one. `getState` uses this
    /// because saving runs on the host main thread and creating a session is expensive.
    pub(crate) fn capture_session_if_initialized(
        &self,
    ) -> Option<Arc<crate::editor::session::EditorSession>> {
        self.capture_session
            .get()
            .and_then(|result| result.as_ref().ok())
            .cloned()
    }

    /// The existing editor session (Capture or ARA); does **not** create one.
    pub(crate) fn existing_editor_session(
        &self,
    ) -> Option<Arc<crate::editor::session::EditorSession>> {
        if let Some(session) = self.capture_session_if_initialized() {
            return Some(session);
        }
        self.document
            .lock_or_recover()
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .and_then(|document| document.existing_editor_session())
    }

    /// Asks the Capture editor session to reload the timeline and re-render (after recording
    /// ends / take switch / clear). Only sets a flag; the session's actor thread loads on its
    /// next turn, because loading is file I/O and commands run on the UI thread.
    pub(crate) fn request_capture_reload(self: &Arc<Self>) {
        // The raw tape follows the take immediately (synthesis takes seconds, and the previous
        // take must never play; see the take comparison in `raw_tape_ready`).
        self.sync_raw_tape();
        // Content changed: the content source latched for this pass is no longer valid.
        self.clear_rung_latch();
        if let Ok(session) = self.capture_session() {
            session.request_reload();
        }
    }

    /// Publishes the active take's raw capture as an **unprocessed** snapshot (see
    /// [`Self::raw_tape`]). Idempotent: called from commands and from synthesis preparation,
    /// and returns early when the take revision is unchanged (no repeated PCM copy).
    pub(crate) fn sync_raw_tape(&self) {
        if !self.capture.has_material() {
            // No material (cleared / not recorded / all silence): drop the pointer so
            // arbitration falls back to passthrough.
            self.raw_tape.clear();
            self.raw_tape_revision.store(0, Ordering::Release);
            // Clear the locator too, else the next input stream would be matched against the
            // previous material and yield a self-consistent but wrong offset.
            self.capture.clear_tape_probe();
            return;
        }
        let revision = self.capture.revision();
        if self.raw_tape_revision.load(Ordering::Acquire) == revision {
            return;
        }
        let Some(tape) = self.capture.raw_tape() else {
            return;
        };
        self.raw_tape.collect_retired();
        let snapshot = crate::capture::snapshot_from_tape(tape);
        if !self.raw_tape.has_capacity(&snapshot) {
            log::warn!(
                "[capture] raw tape does not fit the snapshot budget; keeping the previous one"
            );
            return;
        }
        // The content index and the samples must be the same generation (see
        // `tape_index::TapeProbe`). `publish_shared` is the only entry that publishes and keeps an
        // Arc for the index; `raw_tape()` is already `compact_mono`, so avoid `publish`, which
        // edits the buffer in place.
        let snapshot = std::sync::Arc::new(snapshot);
        match self.raw_tape.publish_shared(snapshot.clone()) {
            Ok(()) => {
                self.raw_tape_revision.store(revision, Ordering::Release);
                if let Some(probe) = crate::capture::tape_probe_from_snapshot(snapshot) {
                    self.capture.publish_tape_probe_object(probe);
                } else {
                    self.capture.clear_tape_probe();
                }
            }
            Err(error) => log::warn!("[capture] raw tape publish failed: {error:?}"),
        }
    }
    /// GUI capability flags only say whether an official write API exists; each clip still
    /// needs a unique real take binding.
    /// Version semantics of the host fade axes; `None` if the version cannot be read (the
    /// frontend stays read-only). Reads **any** owner: `fade_axes_v2` comes from
    /// `GetAppVersion`, identical for every instance in the process.
    pub(crate) fn host_fade_axes(&self) -> Option<bool> {
        self.editor_document().ok().and_then(|document| {
            document
                .renderer_owners()
                .iter()
                .find_map(|owner| owner.native_host().and_then(|host| host.fade_axes_v2()))
        })
    }

    /// Where this instance sits in the host (track FX chain / take FX chain / none). Always
    /// `Unbound` without a native extension (ARA-only / Capture): that is the legacy
    /// behavior, not an error.
    pub(crate) fn host_placement(&self) -> crate::host::reaper::HostPlacement {
        self.native_host()
            .map_or_else(crate::host::reaper::HostPlacement::default, |host| {
                host.placement()
            })
    }

    /// Returns an owning reference to a live entry of the same document; its `project()`
    /// stays pinned to the real project owning it at initialization.
    pub(crate) fn project_history_host(&self) -> Option<Arc<crate::host::NativeHost>> {
        // Non-ARA must also get the host history: requiring a document first meant plain
        // inserts had no undo and MIDI write commands failed. A native host has its own
        // project history; the document only matters for the same-document fallback.
        if let Some(host) = self.native_host().filter(|host| host.has_project_history()) {
            return Some(host);
        }
        let document = self.editor_document().ok()?;
        document.renderer_owners().iter().find_map(|owner| {
            owner
                .native_host()
                .filter(|host| host.has_project_history())
        })
    }
    /// Capture path's capture store.
    pub fn capture(&self) -> &hifishifter_capture::CaptureStore {
        &self.capture
    }

    /// How many frames the host's feed position leads its own UI cursor. For the live playhead
    /// only: the capture band's geometry (`CaptureSpan`) is in the project content domain already
    /// and must not be shifted by it (it drew the band 0.35 s early in VEGAS).
    #[allow(dead_code)] // Production reads the same value from `StreamBlock`.

    /// Current **UI playhead correction** (frames): how far the host-fed position leads the
    /// host's own cursor. Capture ranges are booked in the fed domain, but the displayed
    /// capture bands must use the cursor's domain (see `StreamBlock::playhead_offset`).
    pub(crate) fn ui_playhead_offset(&self) -> i64 {
        self.streams[ProcessStream::Realtime.index()]
            .playhead_offset
            .load(Ordering::Acquire)
    }

    /// Whether the host put this instance's audio into the signal chain (tri-state; see
    /// [crate::host::reaper::FxBypass]). Stored per instance, not on the document.
    ///
    /// This is the last **definite** reading and is not guaranteed fresh (failed samples do
    /// not clear it). To skip rendering based on it, use [`Self::fresh_host_bypass`].
    pub(crate) fn host_bypass(&self) -> crate::host::reaper::FxBypass {
        crate::host::reaper::FxBypass::decode(self.host_bypass.load(Ordering::Acquire))
    }

    /// The bypass reading that may be **used to vote**: definite and fresh, both required.
    /// Anything else returns `None` (abstain), which means render as usual.
    pub(crate) fn fresh_host_bypass(&self) -> Option<crate::host::reaper::FxBypass> {
        let verdict = self.host_bypass();
        if verdict == crate::host::reaper::FxBypass::Unknown {
            return None;
        }
        self.host_bypass_verdict_age()
            .filter(|age| *age <= BYPASS_VERDICT_TTL)
            .map(|_| verdict)
    }

    /// Time since the last **attempted** bypass sample (`None` = never sampled). Reported so
    /// diagnostics can tell `Unknown` apart from "not sampled for a long time". Sampling is
    /// not done in `prepare`, which never runs on the host thread.
    pub(crate) fn host_bypass_age(&self) -> Option<std::time::Duration> {
        elapsed_since(self.host_bypass_sample_ms.load(Ordering::Acquire))
    }

    /// Time since the last **definite** reading (`None` = never read).
    pub(crate) fn host_bypass_verdict_age(&self) -> Option<std::time::Duration> {
        #[cfg(test)]
        if let Some(simulated) = self.simulated_bypass_age() {
            return Some(simulated);
        }
        elapsed_since(self.host_bypass_verdict_ms.load(Ordering::Acquire))
    }

    /// Test only: the artificially aged duration (no such concept in production builds).
    #[cfg(test)]
    fn simulated_bypass_age(&self) -> Option<std::time::Duration> {
        match self.bypass_age_override_ms.load(Ordering::Acquire) {
            0 => None,
            millis => Some(std::time::Duration::from_millis(millis)),
        }
    }

    /// Milliseconds since the last **attempted** sample; `u64::MAX` = never sampled. A
    /// millisecond sentinel instead of `Option<Instant>` avoids a lock just to read a stamp.
    pub(crate) fn host_bypass_sample_age_ms(&self) -> u64 {
        #[cfg(test)]
        if let Some(simulated) = self.simulated_bypass_age() {
            return simulated.as_millis() as u64;
        }
        let at = self.host_bypass_sample_ms.load(Ordering::Acquire);
        if at == 0 {
            u64::MAX
        } else {
            bypass_clock_ms().saturating_sub(at)
        }
    }

    /// Test only: sets the bypass reading directly (no host means nothing to sample).
    #[cfg(test)]
    pub(crate) fn set_host_bypass_for_tests(&self, state: crate::host::reaper::FxBypass) {
        self.bypass_age_override_ms.store(0, Ordering::Release);
        let now = bypass_clock_ms();
        self.host_bypass.store(state.encode(), Ordering::Release);
        self.host_bypass_sample_ms.store(now, Ordering::Release);
        // `Unknown` means "no reading": clear the stamp too, or `fresh_host_bypass` would
        // treat a non-existent verdict as freshly read.
        let stamp = if state == crate::host::reaper::FxBypass::Unknown {
            0
        } else {
            now
        };
        self.host_bypass_verdict_ms.store(stamp, Ordering::Release);
    }

    /// Test only: ages the reading, to pin that an expired reading must not vote.
    #[cfg(test)]
    pub(crate) fn age_host_bypass_for_tests(&self, age: std::time::Duration) {
        self.bypass_age_override_ms
            .store(age.as_millis() as u64, Ordering::Release);
    }

    /// Whether the host created an editor view for this instance.
    pub(crate) fn view_attached(&self) -> bool {
        self.view_attached.load(Ordering::Acquire)
    }

    /// Written by the GUI layer when the view is created / destroyed (see
    /// `EditorClient::open` / `close`).
    pub(crate) fn set_view_attached(&self, attached: bool) {
        self.view_attached.store(attached, Ordering::Release);
    }

    /// UI timer path: samples the bypass reading at its own pace (every 100 ms), not on the
    /// enumeration throttle, which backs off to seconds.
    pub(super) fn poll_host_bypass(&self) {
        const INTERVAL_MS: u64 = 100;
        if self.host_bypass_sample_age_ms() < INTERVAL_MS {
            return;
        }
        self.sample_host_bypass();
    }

    /// Refreshes only the bypass cache (returns whether the **definite** reading changed)
    /// and does **not** invalidate anything. Kept apart from [Self::sample_host_bypass]:
    /// the invalidation path must refresh the cache first. A failed read does not write the
    /// cache (see [Self::host_bypass]).
    pub(crate) fn refresh_host_bypass_cache(&self) -> bool {
        if !self.is_bound() || self.is_closed() {
            return false;
        }
        let Some(host) = self.native_host() else {
            return false;
        };
        let authorized = || !self.is_closed();
        let state = host.fx_bypass_state(&authorized);
        let now = bypass_clock_ms();
        self.host_bypass_sample_ms.store(now, Ordering::Release);
        if state == crate::host::reaper::FxBypass::Unknown {
            return false;
        }
        // The encoding has a single source (`FxBypass::encode`): writer, reader and the
        // diagnostics bundle must read the same byte the same way.
        let previous = crate::host::reaper::FxBypass::decode(
            self.host_bypass.swap(state.encode(), Ordering::AcqRel),
        );
        self.host_bypass_verdict_ms.store(now, Ordering::Release);
        if previous == state {
            return false;
        }
        // Rate-limited warning keyed by "playback" / "editor" (not one shared key) so playback
        // instances are not drowned in `[throttled]`; the note carries the evidence behind the
        // verdict. Rationale in the docs page.
        let note = host.host_bypass_note();
        let detail = if note.is_empty() {
            String::new()
        } else {
            format!(" ({note})")
        };
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            if self.renders_playback() {
                "ara.host-bypass.playback"
            } else {
                "ara.host-bypass.editor"
            },
            format_args!(
                "[ara] writer {} host bypass: {} -> {}{}",
                self.writer_id(),
                previous.as_str(),
                state.as_str(),
                detail
            ),
        );
        true
    }

    /// Samples the bypass reading once and returns whether it changed. Only the
    /// `bypassed -> active` transition touches the render input (see `bypass_action`).
    pub(crate) fn sample_host_bypass(&self) -> bool {
        let before = self.host_bypass();
        if !self.refresh_host_bypass_cache() {
            return false;
        }
        match bypass_action(before, self.host_bypass()) {
            BypassAction::Nothing => {}
            BypassAction::CancelQueue => {
                // Just entered bypass: the in-flight synthesis is unwanted; drop the queue and
                // let the running one return early.
                if let Some(queue) = self.preparation() {
                    queue.cancel();
                }
            }
            BypassAction::InvalidateAndRearm => {
                if let Ok(document) = self.editor_document() {
                    if let Some(editor) = document.existing_editor_session() {
                        editor.rearm_render();
                    }
                    document.invalidate_render_input();
                }
            }
        }
        true
    }

    /// Whether this instance **should** publish snapshots. Separate from `renders_playback()`
    /// (whose "this document's playback is rendered by me" meaning must exclude Capture
    /// instances); used only at render admission.
    pub fn renders(&self) -> bool {
        if self.is_bound() {
            return !self.is_editor_only();
        }
        // Unbound with material can only be Capture, and material is stronger evidence than
        // the shape clock (see the docs page).
        self.capture.has_material()
    }
}

// The encoding tests live in `host::reaper::fx_state`, next to the single definition
// (`FxBypass::encode` / `decode`).

/// What to do after the bypass reading changed. A return value rather than an inline `if`
/// so every transition can be asserted (see the docs page).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BypassAction {
    /// Reading unchanged, or the change is irrelevant to this instance's render scheduling.
    Nothing,
    /// Just entered bypass: drop in-flight synthesis, leave the render input alone.
    CancelQueue,
    /// Left bypass: invalidate the render input and requeue the skipped edit.
    InvalidateAndRearm,
}

/// Pure criterion: which action a reading change triggers.
pub(crate) fn bypass_action(
    before: crate::host::reaper::FxBypass,
    after: crate::host::reaper::FxBypass,
) -> BypassAction {
    use crate::host::reaper::FxBypass;
    if before == after {
        return BypassAction::Nothing;
    }
    if after.is_bypassed() {
        return BypassAction::CancelQueue;
    }
    // Only definite bypassed -> definite active is a transition; `unknown -> active` just
    // means "readable again" and `Unknown` already means "render as usual".
    if before.is_bypassed() && after == FxBypass::Active {
        return BypassAction::InvalidateAndRearm;
    }
    BypassAction::Nothing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::reaper::FxBypass;

    /// Only definite bypassed -> definite active touches the render input. Too wide means a
    /// full re-render on every flicker; too narrow means no new audio after un-bypass.
    #[test]
    fn only_a_real_un_bypass_touches_the_render_input() {
        use BypassAction::{CancelQueue, InvalidateAndRearm, Nothing};
        use FxBypass::{Active, Bypassed, Unknown};
        // Unchanged: nothing to do.
        assert_eq!(bypass_action(Active, Active), Nothing);
        assert_eq!(bypass_action(Bypassed, Bypassed), Nothing);
        // Entering bypass: only drop the queue (other tracks must not re-render for it).
        assert_eq!(bypass_action(Active, Bypassed), CancelQueue);
        assert_eq!(bypass_action(Unknown, Bypassed), CancelQueue);
        // A real un-bypass: invalidate and requeue.
        assert_eq!(bypass_action(Bypassed, Active), InvalidateAndRearm);
        // Easiest to get wrong: "readable again" is not a transition (no re-render storm).
        assert_eq!(bypass_action(Unknown, Active), Nothing);
        assert_eq!(bypass_action(Active, Unknown), Nothing);
        assert_eq!(bypass_action(Bypassed, Unknown), Nothing);
    }
}
