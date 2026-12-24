//! `EditorSession` actor lifecycle and command loop: construction (ARA / capture), mailbox
//! enqueue and budgeted flush, the `run` loop, view revocation and session close.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/session/actor.md

use super::*;
use hifishifter_plugin_core::sync;
impl EditorSession {
    /// Import targets must be tracks the current GUI has authorized (or known to the workspace).
    pub(crate) fn host_track_id(&self, id: &str) -> Result<String, String> {
        let bare = id
            .strip_prefix(&self.namespace)
            .ok_or_else(|| "import track belongs to another editor".to_owned())?;
        // Host UI thread: read the published snapshot, never wait on `timeline`.
        let in_timeline = self.host_track(bare).is_some();
        // A non-ARA host track may have no MIDI item yet, so only the workspace knows it.
        let in_workspace = self.host_midi.track_target(bare).is_some();
        if !in_timeline && !in_workspace {
            return Err("unknown editor import track".into());
        }
        Ok(bare.to_owned())
    }

    /// One actor per real document; worker and session hold `Weak`, so there is no cycle.
    pub(crate) fn new(document: &Arc<DocumentSession>) -> Result<Arc<Self>, String> {
        Self::new_with(SessionBacking::Ara(Arc::downgrade(document)))
    }

    /// Capture-form session: the host gave no ARA, the timeline comes from the capture store
    /// (see [`SessionBacking`]).
    pub(crate) fn new_capture(
        owner: &Arc<crate::render::extension::ExtensionOwner>,
    ) -> Result<Arc<Self>, String> {
        Self::new_with(SessionBacking::Capture(Arc::downgrade(owner)))
    }

    fn new_with(backing: SessionBacking) -> Result<Arc<Self>, String> {
        // No temp sweep here (host UI thread, may hold `DocumentSession::transaction`); the
        // actor's idle tick does it in slices (`temp_sweep::sweep_step`).
        crate::editor::resources::initialize_models();
        // One monotonic counter feeds both the private id namespace and the
        // process-local MCP session serial: the serial is never reused, so an
        // opaque MCP revision from a closed session can never validate against
        // a new session.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let session_serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let namespace = format!("hfs-ui-{}-{}-", std::process::id(), session_serial);
        let (queue, receiver) = mpsc::sync_channel(32);
        let (analysis_sender, analysis_updates) = mpsc::channel();
        // Seed grid, scale and notes from the user settings (they belong to the user, not to a
        // project); `ProjectState::default()` only has factory values.
        let initial_project = {
            let settings = crate::settings_store::settings();
            let mut project = ProjectState::default();
            project.grid_size =
                hifishifter_kernel::config::TimelineSnapSettings::normalize_grid_size(
                    &settings.grid_size,
                );
            let musical = settings.plugin_musical_context;
            project.base_scale =
                hifishifter_kernel::state::model::normalize_scale_key(&musical.base_scale);
            project.use_custom_scale = musical.use_custom_scale && musical.custom_scale.is_some();
            project.custom_scale = musical.custom_scale.map(|scale| scale.normalized());
            project.notes_markdown = crate::editor::notebook::store().notes();
            project
        };
        let session = Arc::new(Self {
            backing,
            timeline: EditorTimelineLock::new(TimelineState::default()),
            pending_capture_edits: Mutex::new(None),
            param_intents: Mutex::new(Vec::new()),
            history: Mutex::new(Default::default()),
            project: Mutex::new(initial_project),
            loaded: Mutex::new(Default::default()),
            session_serial,
            // PCM scratch lives outside `%TEMP%` (disk cleanup would break running renders);
            // the namespace has pid + sequence, so host processes never collide.
            pcm_dir: hifishifter_kernel::config_location::local_data_subdir("pcm").join(&namespace),
            source_files: Default::default(),
            namespace,
            browser_roots: Mutex::new(Vec::new()),
            clipboard_midi: Mutex::new(std::collections::VecDeque::new()),
            display_waveforms: Mutex::new(HashMap::new()),
            peaks: Mutex::new(HashMap::new()),
            queue,
            worker: Mutex::new(None),
            analysis_sender,
            analysis_updates: Mutex::new(analysis_updates),
            views: Mutex::new(HashMap::new()),
            syllable_flights: Mutex::new(HashMap::new()),
            superseded_syllables: Mutex::new(HashMap::new()),
            analysis_cancel: Arc::new(AtomicBool::new(false)),
            analysis_workers: Mutex::new(Vec::new()),
            generation: AtomicU64::new(0),
            timeline_revision: AtomicU64::new(0),
            revision_bumps_dirty: AtomicU64::new(0),
            revision_bumps_publish: AtomicU64::new(0),
            syllable_revision: AtomicU64::new(0),
            emitted_clip_pitch: Mutex::new(HashMap::new()),
            pitch_assembly_pending: Mutex::new(HashMap::new()),
            clip_pitch_emit_seq: AtomicU64::new(0),
            derived_audio_fingerprint: Mutex::new(None),
            revision_bumps_analysis: AtomicU64::new(0),
            params_revision: AtomicU64::new(1),
            last_revision_report: Mutex::new(None),
            clip_count: AtomicU64::new(0),
            ui_index: Mutex::new(Arc::new(UiIndex::default())),
            host_tracks: Mutex::new(Arc::new(Default::default())),
            analysis_abandoned: Mutex::new(std::collections::BTreeSet::new()),
            auto_pitch_write: Mutex::new(AutoPitchWrite::default()),
            suppress_auto_pitch_write: AtomicBool::new(false),
            submitted: AtomicU64::new(0),
            processed: AtomicU64::new(0),
            applied: AtomicU64::new(0),
            host_version: AtomicU64::new(0),
            notified_fingerprint: Mutex::new(None),
            host_midi: crate::host::HostMidiService::default(),
            ui_geometry_version: AtomicU64::new(0),
            ui_presentation_version: AtomicU64::new(0),
            project_duration: AtomicU64::new(0),
            error: Mutex::new(None),
            render_error: Mutex::new(None),
            render_error_code: Mutex::new(None),
            render_error_detail: Mutex::new(None),
            render_requested: AtomicBool::new(false),
            render_request_seq: AtomicU64::new(0),
            #[cfg(any(test, feature = "test-support"))]
            render_starts: AtomicU64::new(0),
            rearm_requests: AtomicU64::new(0),
            bypass_gate_logged: AtomicU8::new(0),
            playhead_gaps: Mutex::new(PlayheadGaps::default()),
            transport_stall: Mutex::new(None),
            pending_since: Mutex::new(None),
            pending_report_stage: std::sync::atomic::AtomicU8::new(0),
            render_task: Mutex::new(None),
            render_started: Mutex::new(None),
            render_announced: AtomicBool::new(false),
            render_progress_bits: AtomicU64::new(f64::NAN.to_bits()),
            render_ticket: AtomicU64::new(0),
            render_progress_ticket: AtomicU64::new(0),
            render_progress_tracked: AtomicBool::new(false),
            render_stage: AtomicU8::new(Stage::Idle.encode()),
            apply_cache: std::sync::RwLock::new(None),
            closed: AtomicBool::new(false),
            host_history: AtomicBool::new(false),
            gesture: Mutex::new(None),
            param_commit_seq: AtomicU64::new(0),
            host_selection: Mutex::new(None),
            reload_requested: AtomicBool::new(false),
            initial_retry_at: Mutex::new(None),
        });
        let weak = Arc::downgrade(&session);
        let worker = std::thread::Builder::new()
            .name("hfs-embedded-editor".into())
            .spawn(move || Self::run(weak, receiver))
            .map_err(|e| format!("create editor command worker: {e}"))?;
        *session.worker.lock_or_recover() = Some(worker);
        crate::editor::events::register(&session);
        // Publish once at creation: the first status poll may precede any command.
        session.publish_apply_state();
        Ok(session)
    }

    pub(crate) fn is_capture(&self) -> bool {
        matches!(self.backing, SessionBacking::Capture(_))
    }

    /// Process-local monotonic session identity (never reused, never persisted).
    pub(crate) fn session_serial(&self) -> u64 {
        self.session_serial
    }

    /// Whether this session has been closed and can no longer serve commands.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// The MCP target id of this editor session, if it can still be a target.
    ///
    /// ARA documents keep `doc:{pid}:{document_id}`; Capture sessions use
    /// `capture:{pid}:{session_serial}`.
    pub fn mcp_target_id(&self) -> Option<String> {
        if self.is_capture() {
            Some(crate::mcp::targets::capture_target_id_for(
                self.session_serial,
            ))
        } else {
            self.document()
                .map(|document| crate::mcp::targets::target_id_for(document.id))
        }
    }

    /// The live ARA document; always `None` for Capture.
    pub(crate) fn document(&self) -> Option<Arc<DocumentSession>> {
        match &self.backing {
            SessionBacking::Ara(document) => document.upgrade(),
            SessionBacking::Capture(_) => None,
        }
    }

    /// For paths that need a document; Capture gets the same error as "document closed".
    pub(super) fn require_document(&self) -> Result<Arc<DocumentSession>, String> {
        self.document()
            .ok_or(crate::editor::errors::DOCUMENT_CLOSED.error())
    }

    /// Timeline generation (advanced by `mark_dirty` and `publish_timeline`); the version gate
    /// of Capture rendering. Distinct from `generation`, which answers "was the edit applied".
    pub(crate) fn timeline_revision(&self) -> u64 {
        self.timeline_revision.load(Ordering::Acquire)
    }

    /// Opaque revision for the MCP plug-in surface. It is derived from the
    /// same atomics the editor uses for edit/host/parameter freshness; any
    /// change that could invalidate an Agent read advances it.
    pub fn mcp_revision(&self) -> String {
        // ARA keeps the historical form exactly (document id in field 2).
        // Capture includes its non-reusable session serial, so two Capture
        // sessions can never share a revision prefix and a revision from one
        // cannot validate against another.
        if self.is_capture() {
            format!(
                "plugin:{}:capture:{}:{}:{}:{}:{}:{}:{}",
                std::process::id(),
                self.session_serial,
                self.generation.load(Ordering::Acquire),
                self.applied.load(Ordering::Acquire),
                self.host_version.load(Ordering::Acquire),
                self.timeline_revision(),
                self.params_revision.load(Ordering::Acquire),
                self.ui_geometry_version.load(Ordering::Acquire),
            )
        } else {
            let document_id = self.document().map(|document| document.id).unwrap_or(0);
            format!(
                "plugin:{}:{}:{}:{}:{}:{}:{}:{}",
                std::process::id(),
                document_id,
                self.generation.load(Ordering::Acquire),
                self.applied.load(Ordering::Acquire),
                self.host_version.load(Ordering::Acquire),
                self.timeline_revision(),
                self.params_revision.load(Ordering::Acquire),
                self.ui_geometry_version.load(Ordering::Acquire),
            )
        }
    }

    /// Submit an in-process non-view request (the plug-in MCP Hub).
    ///
    /// The request goes through the same bounded FIFO or slow lane and the same
    /// `commands::dispatch` implementation as a UI request. It does not require
    /// a `view_id` or `EditorLink`, and it is never inserted into `views`.
    pub fn submit_external(&self, command: &str, args: Value) -> Result<ExternalReply, String> {
        if self.closed.load(Ordering::Acquire) {
            return Err(crate::editor::errors::FX_PROCESSOR_CLOSED.error());
        }
        if self
            .document()
            .as_ref()
            .is_some_and(|document| !document.is_alive())
        {
            return Err(crate::editor::errors::DOCUMENT_CLOSED.error());
        }
        static NEXT_EXTERNAL_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_EXTERNAL_ID.fetch_add(1, Ordering::Relaxed);
        let (reply, receiver) = mpsc::channel();
        let (events, _events_rx) = mpsc::sync_channel(1);
        let closed = Arc::new(AtomicBool::new(false));
        let sink = UiSink {
            view_id: format!("mcp-external-{id}"),
            reply,
            events,
            closed: closed.clone(),
        };
        let request = UiRequest {
            id,
            command: command.to_owned(),
            args,
            sink,
            link: None,
        };
        if crate::editor::commands::is_slow(command) {
            let command = request.command.clone();
            let args = request.args.clone();
            let sink = request.sink.clone();
            crate::editor::slow_lane::submit(crate::editor::slow_lane::SlowTask::reply(
                request.id,
                request.command,
                sink,
                Box::new(move || {
                    crate::editor::commands::dispatch_slow(&command, &args).unwrap_or_else(|| {
                        Err("command is not dispatchable on the slow lane".into())
                    })
                }),
            ))?;
        } else {
            self.queue
                .try_send(Job::Request(request, None))
                .map_err(|error| format!("editor queue unavailable: {error}"))?;
        }
        Ok(ExternalReply { receiver, closed })
    }

    /// B4: log which source advanced the render version (non-audio thread, 20 ms timer).
    /// Healthy: none grow during playback; while drawing, `dirty` and `publish` grow together.
    pub(crate) fn log_revision_bumps(&self) {
        let triple = (
            self.revision_bumps_dirty.load(Ordering::Relaxed),
            self.revision_bumps_publish.load(Ordering::Relaxed),
            self.revision_bumps_analysis.load(Ordering::Relaxed),
        );
        let total = self.timeline_revision.load(Ordering::Acquire);
        let mut last = self.last_revision_report.lock_or_recover();
        if *last == Some(triple) {
            return;
        }
        *last = Some(triple);
        log::warn!(
            "[capture] revision: total={total} dirty={} publish={} analysis={}",
            triple.0,
            triple.1,
            triple.2,
        );
    }

    pub(crate) fn is_loaded(&self) -> bool {
        self.loaded.lock_or_recover().initialized
    }

    pub(crate) fn clip_count(&self) -> u64 {
        self.clip_count.load(Ordering::Acquire)
    }

    /// Request "reload the timeline on the next tick"; called by view-layer `capture_*`
    /// commands (the load does file I/O and must not run on the UI thread).
    pub(crate) fn wake_for_source(&self) {
        let mut next = self.initial_retry_at.lock_or_recover();
        let due = Instant::now() + Duration::from_millis(20);
        *next = Some(next.map_or(due, |previous| previous.min(due)));
        let _ = self.queue.try_send(Job::Wake);
    }

    /// Bounded 32-task FIFO; closing a view cancels its reply, revoking the real component
    /// entry rejects queued requests. Slow commands go to [`crate::editor::slow_lane`]
    /// instead (the FIFO is consumed by one thread).
    pub fn enqueue(&self, request: UiRequest) -> Result<(), String> {
        if self.closed.load(Ordering::Acquire) {
            return Err(crate::editor::errors::FX_PROCESSOR_CLOSED.error());
        }
        // Capture has no document: view ownership was checked when the `webview` link was
        // built, so the lease is only compared when a document exists.
        let document = self.document();
        let lease = match (document.as_ref(), request.link.as_ref()) {
            (Some(document), Some(link)) => Some(link.authorize(document)?),
            _ => None,
        };
        if request.sink.view_id.is_empty()
            || (request.link.is_some() && request.sink.closed.load(Ordering::Acquire))
        {
            return Err(crate::editor::errors::VIEW_CLOSED_OR_UNKNOWN.error());
        }
        let mut views = self.views.lock_or_recover();
        if self.closed.load(Ordering::Acquire) {
            return Err("editor session closed".into());
        }
        if request.link.is_some()
            && views
                .get(&request.sink.view_id)
                .is_some_and(|view| !Arc::ptr_eq(&view.sink.closed, &request.sink.closed))
        {
            return Err(crate::editor::errors::VIEW_IDENTITY_MISMATCH.error());
        }
        let sink = request.sink.clone();
        let route = request.link.clone().zip(lease);
        // Playback observation must not queue behind synthesis: reads an atomic cache only
        // (no actor command / host API / IO); identity and route checks match the normal path.
        if request.command == "get_playback_state" {
            if document
                .as_ref()
                .is_some_and(|document| !document.is_alive())
            {
                return Err(crate::editor::errors::DOCUMENT_CLOSED.error());
            }
            let value = self.playback_state();
            if let (Some(document), Some(link)) = (document.as_ref(), request.link.as_ref()) {
                if Some(link.authorize(document)?) != lease {
                    return Err("editor route changed".into());
                }
            }
            views.insert(
                sink.view_id.clone(),
                RegisteredView {
                    sink: sink.clone(),
                    route,
                },
            );
            sink.response(
                json!({"version":1,"viewId":sink.view_id,"id":request.id,"ok":true,"value":value}),
            );
            return Ok(());
        }
        // Slow lane (criterion: `commands::lane`). Routing happens after the lease / view /
        // closed checks above, so no safety check is bypassed.
        if crate::editor::commands::is_slow(&request.command) {
            if request.command == "analyze_clip_syllables" {
                // The timeline must be frozen on the actor: queue an internal request; the
                // slow task is dispatched in the actor's EnqueueSyllableAnalysis branch.
                self.queue
                    .try_send(Job::EnqueueSyllableAnalysis(request, lease))
                    .map_err(|error| format!("editor queue unavailable: {error}"))?;
            } else {
                let command = request.command.clone();
                let args = request.args.clone();
                crate::editor::slow_lane::submit(crate::editor::slow_lane::SlowTask::reply(
                    request.id,
                    request.command,
                    sink.clone(),
                    Box::new(move || {
                        crate::editor::commands::dispatch_slow(&command, &args).unwrap_or_else(
                            || Err("command is not dispatchable on the slow lane".into()),
                        )
                    }),
                ))?;
            }
            // Register the view as for normal commands so `emit_state` events reach it.
            views.insert(sink.view_id.clone(), RegisteredView { sink, route });
            return Ok(());
        }
        let mutates = crate::editor::commands::mutates_audio(&request.command);
        // Shares the views lock with the worker's check; register and advance only on success.
        self.queue
            .try_send(Job::Request(request, lease))
            .map_err(|e| format!("editor queue unavailable: {e}"))?;
        views.insert(sink.view_id.clone(), RegisteredView { sink, route });
        if mutates {
            self.submitted.fetch_add(1, Ordering::AcqRel);
            self.cancel_render();
        }
        Ok(())
    }

    /// Non-realtime barrier for getState: drains already received tail blocks. A timeout
    /// returns `Err`, never a silent `Ok` (callers rely on the queue being drained).
    /// Default 10 s budget; test-only wrapper, production callers pass explicit budgets.
    #[cfg(test)]
    pub fn flush(&self) -> Result<(), String> {
        self.flush_with_budget(Duration::from_secs(10))
    }

    /// Test only: stops the actor thread so a test can mutate and read the editor state
    /// directly without racing the idle pump.
    #[cfg(test)]
    pub(crate) fn stop_actor_for_test(&self) {
        self.queue.send(Job::Close).unwrap();
        if let Some(worker) = self.worker.lock_or_recover().take() {
            worker.join().unwrap();
        }
    }

    /// Budgeted flush. Uses `try_send` on purpose: the host save thread must never block on a
    /// full queue.
    pub(crate) fn flush_with_budget(&self, budget: Duration) -> Result<(), String> {
        if self.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        let (sender, receiver) = mpsc::channel();
        match self.queue.try_send(Job::Barrier(sender)) {
            Ok(()) => receiver
                .recv_timeout(budget)
                .map_err(|e| format!("editor flush: {e}")),
            Err(mpsc::TrySendError::Full(_)) => Err("editor queue busy".into()),
            Err(mpsc::TrySendError::Disconnected(_)) => Err("editor queue closed".into()),
        }
    }

    /// Revoke replies/subscriptions before the component's stop returns; queued tasks still
    /// check the original route generation themselves.
    pub(crate) fn revoke_closed_views(&self) {
        let document = self.document();
        self.views.lock_or_recover().retain(|_, view| {
            let valid = view.route_is_live(document.as_ref());
            if !valid {
                view.retire();
            }
            valid
        });
    }

    pub fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        {
            let mut views = self.views.lock_or_recover();
            for view in views.values() {
                view.sink.closed.store(true, Ordering::Release);
            }
            views.clear();
        }
        self.analysis_cancel.store(true, Ordering::Release);
        self.source_files.cancel();
        self.fail_pending_syllable_analyses(&crate::editor::errors::DOCUMENT_CLOSED.error());
        self.cancel_render();
        self.submitted.fetch_add(1, Ordering::AcqRel);
        let _ = self.queue.send(Job::Close);
        let worker = self.worker.lock_or_recover().take();
        if let Some(worker) = worker {
            if worker.thread().id() != std::thread::current().id() {
                let _ = worker.join();
            }
        }
        let render = self.render_task.lock_or_recover().take();
        if let Some(render) = render {
            render.cancel.store(true, Ordering::Release);
            if render.worker.thread().id() != std::thread::current().id() {
                let _ = render.worker.join();
            }
        }
        // `render_started` and `render_task` must agree: clear the start time too, or readers
        // would see "rendering" forever.
        self.note_render_finished();
        for worker in self.analysis_workers.lock_or_recover().drain(..) {
            let _ = worker.join();
        }
        // Old views may still hold this Arc: release projection/history/waveform caches.
        *self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline) = Default::default();
        *self.history.lock_or_recover() = Default::default();
        *self.loaded.lock_or_recover() = Default::default();
        self.peaks.lock_or_recover().clear();
        self.clipboard_midi.lock_or_recover().clear();
        // The host-track snapshot is a copy of `ui_tracks`; drop it with the session.
        *self.host_tracks.lock_or_recover() = Arc::new(Default::default());
        // The session is no longer a live target: drop it from the Hub lease.
        crate::mcp::hub::notify_targets_changed();
    }

    fn run(weak: Weak<Self>, receiver: mpsc::Receiver<Job>) {
        let mut deadline: Option<Instant> = None;
        // Retry budget state (see `RENDER_RETRY_BUDGET`); `submitted` (bumped by `enqueue` for
        // `mutates_audio` commands) is the reset key.
        let retry_submitted = weak
            .upgrade()
            .map(|session| session.submitted.load(Ordering::Acquire))
            .unwrap_or(0);
        let mut retry = RetryState::new(retry_submitted);
        // The request sequence acknowledged by the render currently in flight
        // (or most recently completed). Kept by the actor so a request that
        // arrives mid-render is not mistaken for the one already being served.
        let mut acked_request_seq = 0_u64;
        loop {
            if let Some(session) = weak.upgrade() {
                if session.closed.load(Ordering::Acquire) {
                    break;
                }
                let submitted_now = session.submitted.load(Ordering::Acquire);
                if submitted_now != retry.submitted {
                    retry.submitted = submitted_now;
                    retry.rearm();
                }
                session.refresh_host();
                // Announce `active:true` for rounds that outlived the threshold (see
                // `announce_visible_render`); at most one idle cycle (<= 100 ms) late.
                session.announce_visible_render();
                // Bypass-reading heartbeat, independent of any window (one sample per round).
                if let Some(document) = session.document() {
                    document.service_host_bypass_samples();
                }
                // Periodic capture maintenance (spare-buffer refill, auto promote) lives on
                // the actor, not on the window timer, so it runs without a window.
                if let Some(owner) = session.capture_owner() {
                    owner.capture().service();
                    // Preview wrap-up: promote and release the cursor 2 s after the host stops
                    // sending blocks (the audio thread never reads the wall clock).
                    owner.tick_preview_quiet();
                    // Also covers takes restored from the component state manifest (no user
                    // action). Idempotent: one atomic compare if the material is unchanged.
                    owner.sync_raw_tape();
                    // One-shot diagnostic: host gave a position but never any input.
                    owner.capture().report_missing_input_once();
                    // Host-link write-back watch (see `render::link::poll`).
                    crate::render::link::poll(&owner);
                    // The audio thread only sets the `render_wanted` atomic; the actual
                    // synthesis is scheduled here (in-flight check, cancel, retry budget).
                    if owner.take_render_wanted()
                        && !session.render_requested.load(Ordering::Acquire)
                    {
                        session.request_render();
                        deadline = Some(Instant::now());
                    }
                    // No playhead-driven re-render here: Capture renders the whole take
                    // (`window: None`); staleness is handled by `render_wanted` and the
                    // version gate (`capture_prepare_job_inner`).
                    // One-shot diagnostic: material present but no result (deduped by generation).
                    owner.report_pending_synthesis_once();
                    // Block trace of the start window, once, when the audio thread flagged it.
                    if owner.take_trace_wanted() {
                        log::info!(
                            "[capture] suspicious start-window block trace {}",
                            owner.block_diagnostics_json(64)
                        );
                    }
                    // Capture readouts run here: the hosts never call `prepare()` during
                    // playback. The audio thread writes atomics only; formatting stays here.
                    owner.log_click_report();
                    owner.log_capture_context();
                    owner.log_capture_report();
                    // Pass-boundary diagnostics (`feed begin/end`, `pass begin`, anchor probe,
                    // no-mapping note) are queued by the audio thread; log them here.
                    owner.flush_realtime_logs();
                    // `run end` is stored by the audio thread in a pending slot (no format! on
                    // the RT thread); this non-realtime reader prints the line.
                    if let Some(line) = owner.take_pending_run_end_log() {
                        log::info!("{line}");
                    }
                    owner.log_buffer_audit();
                    // B4: attribution of version bumps ("who triggered the recompute").
                    session.log_revision_bumps();
                }
                // Capture: the view layer sets the flag (UI thread, no file I/O); consumed here.
                if session.reload_requested.swap(false, Ordering::AcqRel) {
                    if let Err(error) = session.ensure_loaded(true) {
                        *session.error.lock_or_recover() = Some(error);
                    }
                    session.emit_state();
                }
                if let Some(render) = session.render_task.lock_or_recover().as_ref() {
                    if render.ticket != session.submitted.load(Ordering::Acquire)
                        || render.generation != session.generation.load(Ordering::Acquire)
                        || session.host_write_pending()
                    {
                        render.cancel.store(true, Ordering::Release);
                    }
                }
                if let Some((generation, ticket, cancelled, result)) = session.complete_render() {
                    // The completion event carries no progress (`null`): job end means no
                    // progress, or the frontend keeps showing 100%.
                    session.emit(
                        "playback_rendering_state",
                        json!({"active":false,"progress":None::<f64>,"target":"background"}),
                    );
                    let current = !cancelled
                        && ticket == session.submitted.load(Ordering::Acquire)
                        && generation == session.generation.load(Ordering::Acquire);
                    if current {
                        match result {
                            Ok(ApplyOutcome::Published) => {
                                session.applied.store(generation, Ordering::Release);
                                // A newer request may have arrived while this render
                                // was running. Only acknowledge the request we served;
                                // leaving `render_requested` set makes the actor schedule
                                // one follow-up render for the newer request.
                                if session.render_request_seq.load(Ordering::Acquire)
                                    == acked_request_seq
                                {
                                    session.render_requested.store(false, Ordering::Release);
                                }
                                session.clear_render_error();
                                retry.rearm();
                            }
                            Ok(ApplyOutcome::Silent) => {
                                // No audio content (MIDI only): mark applied (retrying gives
                                // the same silence) and clear any stale NoRenderableClip error.
                                session.applied.store(generation, Ordering::Release);
                                if session.render_request_seq.load(Ordering::Acquire)
                                    == acked_request_seq
                                {
                                    session.render_requested.store(false, Ordering::Release);
                                }
                                session.clear_render_error();
                                retry.rearm();
                            }
                            Ok(ApplyOutcome::Nothing { report }) => {
                                // Do not write `applied`: the host published an empty model
                                // for a moment; real content has not arrived yet.
                                if let Some(streak) = report {
                                    // Empty past the budget (10 s): tell the user; short
                                    // sentence for the UI, long one for log and tooltip.
                                    session.note_render_error(
                                        RenderErrorCode::NoRenderableClip,
                                        "No audio reached the renderer for 10 s; the host is publishing an empty timeline",
                                        format!(
                                            "no renderable clip reached the renderer for {} ms ({} empty rounds); the host published an empty model",
                                            streak.elapsed_ms, streak.rounds
                                        ),
                                    );
                                }
                                // Empty rounds back off (see `DocumentSession::empty_round_retry`),
                                // not a fixed 150 ms loop.
                                deadline = Some(Instant::now() + session.empty_round_retry());
                            }
                            Err(error) => {
                                let RenderAction::Retry(delay) = retry.classify(&session, error);
                                deadline = Some(Instant::now() + delay);
                            }
                        }
                    } else {
                        deadline = Some(Instant::now() + Duration::from_millis(150));
                    }
                    session.emit_state();
                }
                if session.refresh_analysis() {
                    // Analysis progressed: earlier failures may be moot, re-arm retries.
                    retry.rearm();
                    deadline = Some(Instant::now() + Duration::from_millis(150));
                }
                // Service point of auto-write take pitch; the timeline is stable here.
                session.service_auto_pitch_write();
                let newer_request =
                    session.render_request_seq.load(Ordering::Acquire) != acked_request_seq;
                if deadline.is_none()
                    && (session.render_requested.load(Ordering::Acquire) || newer_request)
                    // A render already in flight owns the current request. While it
                    // runs, only a newer sequenced request deserves a deadline;
                    // otherwise the polling deadline outlives the render and starts
                    // an unrequested duplicate render after completion.
                    && (newer_request || session.render_task.lock_or_recover().is_none())
                    // Only terminal errors (panic poisoning / document closed / lease revoked)
                    // stop auto render; transient conflicts must not.
                    && session
                        .error
                        .lock_or_recover()
                        .as_deref()
                        .is_none_or(|error| crate::editor::classify_error(error) != "terminal")
                {
                    deadline = Some(Instant::now() + Duration::from_millis(150));
                }
                // Due apply goes before the next read-only poll (no synthesis starvation).
                if deadline.is_some_and(|d| d <= Instant::now()) {
                    let ticket = session.submitted.load(Ordering::Acquire);
                    if session.render_task.lock_or_recover().is_some()
                        || session
                            .document()
                            .is_some_and(|doc| doc.host_undo.pending.load(Ordering::Acquire))
                    {
                        deadline = Some(Instant::now() + Duration::from_millis(50));
                    } else if session.processed.load(Ordering::Acquire) < ticket {
                        // `<`, not `!=`: `submitted` is bumped after `try_send`, so `processed`
                        // can briefly lead; `!=` would read that as pending work (retry storm).
                        deadline = Some(Instant::now() + Duration::from_millis(1));
                    } else {
                        deadline = None;
                        let request_seq = session.render_request_seq.load(Ordering::Acquire);
                        if let Err(error) = session.start_render(ticket) {
                            session.emit("playback_rendering_state",json!({"active":false,"progress":None::<f64>,"target":"background"}));
                            let RenderAction::Retry(delay) = retry.classify(&session, error);
                            deadline = Some(Instant::now() + delay);
                            session.emit_state();
                        } else {
                            acked_request_seq = request_seq;
                        }
                    }
                }
            } else {
                break;
            }
            let mut wait = deadline
                .map(|d| d.saturating_duration_since(Instant::now()))
                .unwrap_or(Duration::from_millis(100));
            // Clamp the sleep to the auto-write due time (min 10 ms; not a busy wait).
            if let Some(hint) = weak.upgrade().and_then(|s| s.auto_pitch_write_wait()) {
                wait = wait.min(hint.max(Duration::from_millis(10)));
            }
            match receiver.recv_timeout(wait) {
                Ok(Job::Close) => break,
                Ok(Job::Barrier(sender)) => {
                    let _ = sender.send(());
                }
                // A reload counts as a user action: re-arm the retry budget.
                Ok(Job::Wake) => retry.rearm(),
                Ok(Job::SyllableAnalysisBatch(completion)) => {
                    let Some(session) = weak.upgrade() else {
                        break;
                    };
                    let completion = *completion;
                    session.commit_syllable_analysis_batch(
                        completion.id,
                        &completion.sink,
                        completion.batched,
                        completion.slots,
                        completion.results.into_iter(),
                    );
                    session.emit_state();
                }
                Ok(Job::EnqueueSyllableAnalysis(request, lease)) => {
                    let Some(session) = weak.upgrade() else {
                        break;
                    };
                    if session.closed.load(Ordering::Acquire) {
                        break;
                    }
                    let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        if let Some(link) = &request.link {
                            if let Some(document) = session.document() {
                                if Some(link.authorize(&document)?) != lease {
                                    return Err(
                                        crate::editor::errors::ROUTE_CHANGED_WHILE_QUEUED.error()
                                    );
                                }
                            } else if lease.is_some() {
                                return Err(
                                    crate::editor::errors::ROUTE_CHANGED_WHILE_QUEUED.error()
                                );
                            }
                            let views = session.views.lock_or_recover();
                            match views.get(&request.sink.view_id) {
                                Some(view)
                                    if !Arc::ptr_eq(&view.sink.closed, &request.sink.closed) =>
                                {
                                    return Err("editor view identity mismatch".into());
                                }
                                None if !request.sink.closed.load(Ordering::Acquire) => {
                                    return Err("editor view closed or unknown".into());
                                }
                                _ => {}
                            }
                        }
                        let batched = request.args.get("clipIds").is_some();
                        let clip_ids: Vec<String> = match request.args.get("clipIds") {
                            Some(Value::Array(items)) => items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect(),
                            _ => vec![request
                                .args
                                .get("clipId")
                                .and_then(Value::as_str)
                                .ok_or("clipId missing")?
                                .to_owned()],
                        };
                        if clip_ids.is_empty() || clip_ids.len() > 512 {
                            return Err("clipIds must contain 1..=512 ids".into());
                        }
                        let slots = session.begin_syllable_analysis_batch(
                            &clip_ids,
                            request.id,
                            &request.sink,
                        )?;
                        let requests = slots
                            .iter()
                            .filter_map(|slot| match slot {
                                super::SyllableBatchSlot::Request(request) => {
                                    Some(request.as_ref().clone())
                                }
                                _ => None,
                            })
                            .collect::<Vec<_>>();
                        let request_count = requests.len();
                        let total_slots = slots.len();
                        let commit_id = request.id;
                        let commit_sink = request.sink.clone();
                        let commit_session = Arc::downgrade(&session);
                        if requests.is_empty() {
                            // Every clip was already current (or already running):
                            // answer without occupying the slow lane.
                            session.commit_syllable_analysis_batch(
                                commit_id,
                                &commit_sink,
                                batched,
                                slots,
                                Vec::new().into_iter(),
                            );
                            return Ok(());
                        }
                        crate::editor::slow_lane::submit(
                            crate::editor::slow_lane::SlowTask::commit(
                                commit_id,
                                "analyze_clip_syllables".into(),
                                Box::new(move || {
                                    let results = crate::editor::commands::analyze_syllables_batch(
                                        requests,
                                        total_slots,
                                    )
                                    .into_iter()
                                    .map(|(_, result)| result)
                                    .collect::<Vec<_>>();
                                    Ok(json!({"results": results}))
                                }),
                                Box::new(move |result| {
                                    if let Some(session) = commit_session.upgrade() {
                                        let results = match result {
                                            Ok(value) => value["results"]
                                                .as_array()
                                                .map(|items| {
                                                    items
                                                        .iter()
                                                        .cloned()
                                                        .map(Ok)
                                                        .collect::<Vec<_>>()
                                                })
                                                .unwrap_or_default(),
                                            Err(error) => vec![Err(error)],
                                        };
                                        let mut results = results.into_iter();
                                        let mut completed = Vec::with_capacity(request_count);
                                        for result in results.by_ref().take(request_count) {
                                            completed.push(result);
                                        }
                                        while completed.len() < request_count {
                                            completed.push(Err("analysis_cancelled".into()));
                                        }
                                        // The compute thread never touches session state: hand
                                        // the batch back to the actor (identity gate, take write).
                                        let _ = session.queue.send(Job::SyllableAnalysisBatch(
                                            Box::new(super::SyllableAnalysisBatchCompletion {
                                                id: commit_id,
                                                sink: commit_sink,
                                                batched,
                                                slots,
                                                results: completed,
                                            }),
                                        ));
                                    }
                                }),
                            ),
                        )
                    }))
                    .unwrap_or_else(|_| Err("syllable analysis dispatch panicked".into()));
                    if let Err(error) = response {
                        // Dispatch failed after registration: release the in-flight table, or
                        // retries would hit the same key forever.
                        let keys = session
                            .syllable_flights
                            .lock_or_recover()
                            .iter()
                            .filter(|(_, flight)| {
                                flight.waiters.iter().any(|waiter| {
                                    waiter.id == request.id
                                        && waiter.sink.view_id == request.sink.view_id
                                })
                            })
                            .map(|(key, _)| key.clone())
                            .collect::<Vec<_>>();
                        for key in keys {
                            session.syllable_flights.lock_or_recover().remove(&key);
                        }
                        let response = json!({
                            "version":1,
                            "viewId":request.sink.view_id,
                            "id":request.id,
                            "ok":false,
                            "errorKind":crate::editor::classify_error(&error),
                            "errorCode":crate::editor::errors::terminal_error_code(&error),
                            "error":error,
                        });
                        request.sink.response(response);
                    }
                }
                Ok(Job::Request(request, lease)) => {
                    let Some(session) = weak.upgrade() else {
                        break;
                    };
                    if session.closed.load(Ordering::Acquire) {
                        break;
                    }
                    let before = session.generation.load(Ordering::Acquire);
                    let mutates = crate::editor::commands::mutates_audio(&request.command);
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        if let Some(link) = &request.link {
                            // Capture has no document, so the lease check is skipped; the view
                            // table below answers view identity.
                            if let Some(document) = session.document() {
                                if Some(link.authorize(&document)?) != lease {
                                    return Err(
                                        crate::editor::errors::ROUTE_CHANGED_WHILE_QUEUED.error()
                                    );
                                }
                            } else if lease.is_some() {
                                return Err(
                                    crate::editor::errors::ROUTE_CHANGED_WHILE_QUEUED.error()
                                );
                            }
                            let views = session.views.lock_or_recover();
                            // Closing a view only cancels the reply; a queued tail request keeps
                            // the identity and route generation verified at enqueue. A new view
                            // with the same name must not replace the original request.
                            match views.get(&request.sink.view_id) {
                                Some(view)
                                    if !Arc::ptr_eq(&view.sink.closed, &request.sink.closed) =>
                                {
                                    return Err("editor view identity mismatch".into())
                                }
                                None if !request.sink.closed.load(Ordering::Acquire) => {
                                    return Err("editor view closed or unknown".into())
                                }
                                _ => {}
                            }
                        }
                        crate::editor::commands::dispatch(&session, &request.command, request.args)
                    }))
                    .unwrap_or_else(|_| Err("editor command panicked".into()));
                    if mutates {
                        session.processed.fetch_add(1, Ordering::AcqRel);
                    }
                    // Read-only commands do not schedule analysis (it clones the whole timeline;
                    // the 250 ms state poll would repeat it) unless the generation moved.
                    if mutates || session.generation.load(Ordering::Acquire) != before {
                        session.schedule_analysis();
                    }
                    if session.generation.load(Ordering::Acquire) != before {
                        deadline = Some(Instant::now() + Duration::from_millis(150));
                    }
                    let response = match result {
                        Ok(value) => {
                            json!({"version":1,"viewId":request.sink.view_id,"id":request.id,"ok":true,"value":value})
                        }
                        Err(error) => {
                            // The single exit of all actor command failures: log one rate-limited
                            // line per command; caller-handled errors (`errors::is_caller_handled`)
                            // drop to DEBUG.
                            let level = if crate::editor::errors::is_caller_handled(&error) {
                                log::Level::Debug
                            } else {
                                log::Level::Warn
                            };
                            hifishifter_kernel::log_limiter::emit_limited_key(
                                level,
                                &format!("cmd_failed:{}", request.command),
                                format_args!("[cmd] {} failed (actor): {error}", request.command),
                            );
                            // Same protocol as `webview.rs`: terminal errors carry `errorKind`.
                            json!({"version":1,"viewId":request.sink.view_id,"id":request.id,"ok":false,
                                "errorKind":crate::editor::classify_error(&error),
                                "errorCode":crate::editor::errors::terminal_error_code(&error),"error":error})
                        }
                    };
                    request.sink.response(response);
                    session.emit_state();
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Sweep one stale temp dir only when the queue is idle; not in tests (it
                    // would scan and delete real user directories).
                    #[cfg(not(test))]
                    crate::editor::temp_sweep::sweep_step();
                }
            }
        }
    }

    /// Whether this session's audio thread has a servable snapshot (see `render_audible_stale`).
    pub(super) fn has_serviceable_snapshot(&self) -> bool {
        if let Some(owner) = self.capture_owner() {
            return owner.has_serviceable_snapshot();
        }
        self.document().is_some_and(|document| {
            document
                .renderer_owners()
                .iter()
                .any(|owner| owner.has_serviceable_snapshot())
        })
    }

    pub(in crate::editor) fn state(&self) -> Value {
        let generation = self.generation.load(Ordering::Acquire);
        let applied = self.applied.load(Ordering::Acquire);
        let states = self
            .document()
            .map(|document| {
                document
                    .renderer_owners()
                    .into_iter()
                    .map(|owner| owner.preparation_state())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        // Host preparation is not the only host-side wait: `clear_renderers`
        // takes the model out of settled state until the host re-delivers it.
        // An already-published snapshot is stale during that window, so the
        // apply state must stay pending instead of reporting it as current.
        let host_pending = states.iter().any(|state| state.0)
            || self
                .document()
                .is_some_and(|document| !document.model_settled.load(Ordering::Acquire));
        let host_error = states.into_iter().find_map(|state| state.1);
        let analysis_pending = self.requires_analysis(
            &self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline),
        );
        // All readings in one go (`RenderReadout`): progress belongs to the current job only;
        // "has a task" is read after the visibility threshold (`RENDER_VISIBLE_AFTER_MS`).
        let readout = self.render_readout();
        let rendering = readout.visible;
        let render_ticket = readout.ticket;
        let render_progress = readout.progress;
        let stage = readout.stage;
        // "Is what you hear stale": see `RenderReadout::audible_stale`.
        let audible_stale = readout.audible_stale();
        // In-flight media is decided by `media_in_flight_items` only (unavailable clips are
        // terminal and must not keep the state pending).
        let inventory_pending = {
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            self.document()
                .is_some_and(|document| document.media_in_flight_items(&timeline) > 0)
        };
        let pending = generation != applied
            || host_pending
            || inventory_pending
            || analysis_pending
            || rendering
            || self.render_requested.load(Ordering::Acquire);
        self.note_pending_components(
            pending,
            generation,
            applied,
            host_pending,
            inventory_pending,
            analysis_pending,
            rendering,
        );
        // The status bar answers one question: is what you hear the current edit. Four
        // exclusive readings: `preparing` (no servable output yet), `stale` (output is not the
        // current edit), `awaiting-analysis`, `current`.
        let audible_state = if !self.has_serviceable_snapshot() {
            "preparing"
        } else if audible_stale {
            "stale"
        } else if analysis_pending {
            "awaiting-analysis"
        } else {
            "current"
        };
        // Three error layers merge here: `self.error` (terminal), `render_error` (this round
        // did not land), `host_error` (host-reported). Code and detail belong to render only.
        let base_error = self.error.lock_or_recover().clone();
        let render_error = self.render_error.lock_or_recover().clone();
        let (error_code, error_detail) = if base_error.is_none() && render_error.is_some() {
            (
                json!(self.render_error_code.lock_or_recover().unwrap_or(0)),
                json!(self.render_error_detail.lock_or_recover().clone()),
            )
        } else {
            (Value::Null, Value::Null)
        };
        let error = base_error.or(render_error).or(host_error);
        json!({
            // Mode is in the snapshot because bootstrap is computed at window creation, before
            // the 5 s grace period after `setActive` settles the form.
            "mode":if self.is_capture(){"capture"}else{"ara"},
            "generation":generation,"applied_generation":applied,"pending":pending,
            // Reported separately: analysis is the only long step (lets the UI tell stuck from
            // running).
            "analysis_pending":analysis_pending,
            // Derived state: events use `try_send` (may drop), the 250 ms snapshot self-heals.
            "rendering_active":rendering,
            // Render progress (0..1 or null); the snapshot is authoritative. `0` is a real
            // reading, `null` means no progress.
            "render_progress":render_progress,
            // Job ticket; same number as the event `pass`.
            "render_pass":render_ticket,
            // Job stage (`null` = none): preparing / synthesizing / publishing.
            "render_stage":stage,
            // Host bypass: active / bypassed / unknown; when bypassed the plugin deliberately
            // does not render.
            "host_bypass":self.document().map(|document| document.host_bypass().as_str()),
            // The status bar's "rendering" reads this one.
            "render_audible_stale":audible_stale,
            // The only field driving status-bar text; `pending` is kept for diagnostics only.
            "audible_state":audible_state,
            // "Was my edit adopted": rejected / skipped / no baseline / protected / replay
            // exhausted all show here; drives no text.
            "edit_health":self.document().map(|document|document.edit_health_json())
                .unwrap_or(serde_json::Value::Null),
            "param_health":self.document().map(|document| {
                let authority = document.authority_snapshot();
                serde_json::json!({
                    "authorityRevision": authority.revision,
                    "roots": authority.roots.len(),
                    "runs": authority.run_count(),
                    "samples": authority.sample_count(),
                    "hash": authority.content_hash(),
                    "lastGeometry": document.last_geometry_report.lock_or_recover().as_ref().map(|report| serde_json::json!({
                        "affected": report.affected_runs,
                        "split": report.split_runs,
                        "cleared": report.cleared_runs,
                        "unknown": report.unknown,
                    })),
                })
            }).unwrap_or(serde_json::Value::Null),
            "host_version":self.host_version.load(Ordering::Acquire),
            // `plugin_get_apply_state` answers a same-shape `busy` payload without a cache.
            "busy":false,
            "error":error,
            // Append-only: protocol code and full diagnostic (`errorDetail` is for tooltips).
            "errorCode":error_code,
            "errorDetail":error_detail,
            "connected":!self.closed.load(Ordering::Acquire),
            "ready":self.loaded.lock_or_recover().initialized})
    }
}
