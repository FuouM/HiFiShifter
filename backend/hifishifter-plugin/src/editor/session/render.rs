//! Render-domain commands of `EditorSession`: background render start / cancel / completion,
//! retry budget and backoff, workspace edit commit (apply), progress and error readouts.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/session/render.md

use super::*;
use hifishifter_plugin_core::sync;

/// The five render readings of the status bar (returned by [`EditorSession::render_readout`]);
/// one struct so they are sampled at the same instant and are self-consistent.
pub(super) struct RenderReadout {
    pub(super) visible: bool,
    pub(super) progress: Option<f64>,
    pub(super) stage: Option<&'static str>,
    pub(super) ticket: u64,
    /// Whether the audio thread has a servable snapshot now (`false` = cold start / material not
    /// materialized); two of the four `audible_state` tiers depend on it (see `apply_state`).
    pub(super) serviceable: bool,
}

impl RenderReadout {
    /// "Is what you hear the current edit": a job is running **and** the audio thread has no
    /// servable snapshot. Separate from `visible` (a refresh with a servable old snapshot changes
    /// nothing audible and must not show "rendering").
    pub(super) fn audible_stale(&self) -> bool {
        self.visible && !self.serviceable
    }
}

impl EditorSession {
    /// Restore the UI timeline to **audio authority** form for Capture rendering: UI
    /// `source_path` is this session's private analysis copy, while `RenderInput.sources` is
    /// indexed by **source id**. Parameter curves are unaffected.
    pub(crate) fn render_timeline(&self) -> Result<TimelineState, String> {
        self.native_timeline(
            self.timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clone(),
        )
    }

    /// Re-queue "this edit has not been rendered yet" (advances no ticket). Combines
    /// [`Self::wake_for_source`] (actor retries loading) with `render_requested` (actually
    /// queues the render). Needed when the host restores this FX from bypass: edits made during
    /// bypass were never rendered and invalidating render input alone yields no new audio.
    pub(crate) fn rearm_render(&self) {
        self.request_render();
        self.rearm_requests.fetch_add(1, Ordering::AcqRel);
        let _ = self.queue.try_send(Job::Wake);
    }

    /// Mark that audio work is pending and advance its sequence first. The
    /// actor compares the sequence against the request it acknowledged so a
    /// request arriving mid-render is never cleared by that render's completion.
    pub(super) fn request_render(&self) {
        self.render_request_seq.fetch_add(1, Ordering::AcqRel);
        self.render_requested.store(true, Ordering::Release);
    }

    /// Cumulative `rearm_render` calls (diagnostic / regression reading); a monotonic count
    /// because `render_requested` is cleared as soon as the render runs.
    #[cfg(any(test, feature = "test-support"))]
    // The test-support build does not compile the `#[cfg(test)]` modules, so this readout has
    // no in-product caller there (same as `host::reaper::geometry_tests`): silence dead_code.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn rearm_requests(&self) -> u64 {
        self.rearm_requests.load(Ordering::Acquire)
    }

    /// Whether a render is already queued (read-only window on `render_requested`). Inventory
    /// refresh asks: a queued/in-flight render re-checks its version (`render_ticket_locked`
    /// includes the epoch) and recomputes, so another rearm would be duplicate scheduling and
    /// could race a render on old geometry.
    pub(crate) fn render_pending(&self) -> bool {
        self.render_requested.load(Ordering::Acquire)
    }

    pub(crate) fn request_reload(&self) {
        self.reload_requested.store(true, Ordering::Release);
        // Do not advance `submitted`: `submitted` / `processed` are the ledger of **user edits**
        // (`processed` is only paid by `Job::Request` with `mutates_audio`), and a reload is
        // neither; advancing it would make `processed < submitted` forever true (1 ms spin,
        // `start_render` never reached, only pass-through audible). A dedicated wake gives
        // immediacy; if the bounded queue is full, `reload_requested` is already set and the
        // idle 100 ms poll consumes it.
        let _ = self.queue.try_send(Job::Wake);
    }

    /// Only sets the cancel flag, never joins or waits for DSP, so FIFO parameter I/O and flush
    /// keep running.
    pub(super) fn cancel_render(&self) {
        if let Some(render) = self.render_task.lock_or_recover().as_ref() {
            render.cancel.store(true, Ordering::Release);
        }
    }

    pub(super) fn complete_render(&self) -> Option<(u64, u64, bool, Result<ApplyOutcome, String>)> {
        let mut task = self.render_task.lock_or_recover();
        let current = task.as_ref()?;
        let result = match current.reply.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("DSP worker disconnected".into()),
        };
        let current = task.take().unwrap();
        drop(task);
        // Close the readings as soon as the task leaves the container (see
        // [`Self::render_visible`]); clearing late keeps a finished round on the status bar.
        self.note_render_finished();
        // Back to "no progress" after the task ends. Order matters: clear the ticket first so a
        // still-running progress callback stops writing (the second source of "always 100%").
        self.render_ticket.store(0, Ordering::Release);
        self.render_progress_ticket.store(0, Ordering::Release);
        self.render_progress_tracked.store(false, Ordering::Release);
        self.render_stage
            .store(Stage::Idle.encode(), Ordering::Release);
        self.render_progress_bits
            .store(f64::NAN.to_bits(), Ordering::Release);
        let cancelled = current.cancel.load(Ordering::Acquire);
        let _ = current.worker.join();
        Some((current.generation, current.ticket, cancelled, result))
    }

    /// Commit a timeline to the document as a **user edit** (one attempt); split out of
    /// `publish_timeline` so a replay only has to "take a fresh baseline, submit again".
    pub(super) fn submit_workspace_edit(&self, timeline: &TimelineState) -> Result<(), String> {
        let document = self.require_document()?;
        let groups = document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .groups
            .clone();
        let groups = if groups.is_empty() {
            None
        } else {
            Some(groups.with_processing_from(timeline, &document.group_aliases(&self.namespace))?)
        };
        let native = self.native_timeline(timeline.clone())?;
        let (edit, model, baseline) = {
            let loaded = self.loaded.lock_or_recover();
            (loaded.edit, loaded.model, loaded.view.clone())
        };
        // No baseline means this session never read the workspace (window just created): not a
        // conflict, an actionable message.
        let Some(baseline) = baseline else {
            return Err(
                "Conflict: the editor has not read the workspace yet; reopen the plugin window"
                    .into(),
            );
        };
        let versions =
            document.accept_workspace_edits_with_groups(edit, model, &native, &baseline, groups)?;
        let mut loaded = self.loaded.lock_or_recover();
        loaded.edit = versions.0;
        loaded.model = versions.1;
        // Write as a pair: `accept` returns the next baseline of the view the editor shows;
        // without storing it the next commit's baseline lags a generation.
        loaded.view = Some(versions.2);
        self.param_intents.lock_or_recover().clear();
        Ok(())
    }

    /// Take a fresh workspace view as the next commit's delta baseline; a stale baseline would
    /// replay geometry changes as "user changed the parameter" (`capture_changes` records only
    /// differences to the baseline).
    pub(super) fn refresh_baseline(&self) -> Result<(), String> {
        let document = self.require_document()?;
        let versions = document.editor_versions()?;
        let view = document.workspace_view()?;
        let mut loaded = self.loaded.lock_or_recover();
        loaded.edit = versions.0;
        loaded.model = versions.1;
        loaded.view = Some(view);
        Ok(())
    }

    /// Pre-check of the background apply job; `None` = deliberately no job this round (host
    /// bypassed this FX). Original-line assembly stays on the actor; only the confirmed version
    /// ticket goes to the DSP thread.
    pub(super) fn prepare_apply(&self) -> Result<Option<(Arc<DocumentSession>, u64)>, String> {
        // R7: only **terminal** errors short-circuit auto render. A transient `Conflict: ...`
        // converges, but `self.error` is only cleared by a successful commit or `ensure_loaded`,
        // so one conflict could leave the audio on an old version. Transient conflicts go to
        // `render_error` only; replay (`publish_timeline`) makes up the edit.
        if let Some(error) = self.error.lock_or_recover().clone() {
            if !crate::editor::errors::is_replayable_edit_conflict(&error) {
                return Err(error);
            }
        }
        self.complete_cached_analysis();
        if let Some(error) = self.error.lock_or_recover().clone() {
            return Err(error);
        }
        // The ticket is taken by the render entry itself; `loaded` is the ticket of the editor's
        // last workspace read and as a render guard it would make every stroke Conflict.
        let document = self.require_document()?;
        let generation = self.generation.load(Ordering::Acquire);
        // The bypass gate must be here, not only in `prepare()`: `prepare()` guards the
        // real-time snapshot, while the background apply job (publish_timeline -> start_render ->
        // prepare_apply -> apply_workspace_edits_with_progress -> render_with_progress ->
        // mix_interleaved) never calls it. Skip only on a definite bypass: `Unknown` (every
        // non-REAPER host, unreadable readings) renders as usual or would go silent.
        let (bypass, votes) = document.bypass_sample();
        self.log_bypass_gate(bypass, &votes);
        if bypass.is_bypassed() {
            // Must settle, or `pending` stays true (`generation != applied`). `applied =
            // generation` is honest: the host does not read our output during bypass, and
            // `sample_host_bypass` re-queues the ticket on un-bypass (`rearm_render`).
            self.applied.store(generation, Ordering::Release);
            self.render_requested.store(false, Ordering::Release);
            self.clear_render_error();
            self.emit_state();
            return Ok(None);
        }
        // An all-zero placeholder original line is not a finished unvoiced analysis; keep the old
        // snapshot and dirty generation until it converges. After the bypass gate: "whether to
        // work" precedes "can it start", or an unconverged analysis would keep the gate from ever
        // being reached.
        if self.requires_analysis(
            &self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline),
        ) {
            return Err("pitch analysis pending".into());
        }
        Ok(Some((document, generation)))
    }

    /// One log line describing how this round's bypass gate was decided, written only when the
    /// verdict changes (dedupe uses the return value of `emit_limited_key` to confirm the line
    /// was really written).
    fn log_bypass_gate(
        &self,
        verdict: crate::host::reaper::FxBypass,
        votes: &[(u64, bool, crate::host::reaper::FxBypass, Option<u64>)],
    ) {
        let decision = if verdict.is_bypassed() { 2_u8 } else { 1 };
        if self.bypass_gate_logged.load(Ordering::Acquire) == decision {
            return;
        }
        // Three counts plus the first `active` writer are enough (53 instances made a ~1 KB line).
        let mut active = 0usize;
        let mut bypassed = 0usize;
        let mut unknown = 0usize;
        let mut first_active: Option<String> = None;
        let mut oldest_age: Option<u64> = None;
        for (writer, playback, reading, age) in votes {
            match reading {
                crate::host::reaper::FxBypass::Active => {
                    active += 1;
                    if first_active.is_none() {
                        first_active =
                            Some(format!("{writer}{}", if *playback { "p" } else { "e" }));
                    }
                }
                crate::host::reaper::FxBypass::Bypassed => bypassed += 1,
                crate::host::reaper::FxBypass::Unknown => unknown += 1,
            }
            if let Some(age) = age {
                oldest_age = Some(oldest_age.map_or(*age, |oldest: u64| oldest.max(*age)));
            }
        }
        let table = format!(
            "total={} active={active} bypassed={bypassed} unknown={unknown} oldest_age_ms={} first_active={}",
            votes.len(),
            oldest_age.map_or_else(|| "never".to_owned(), |age| age.to_string()),
            first_active.as_deref().unwrap_or("none"),
        );
        let written = hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.bypass.gate",
            format_args!(
                "[ara] bypass gate: {}; writers(e/p=editor/playback)=[{}]; background job {}",
                verdict.as_str(),
                table,
                if verdict.is_bypassed() {
                    "skipped"
                } else {
                    "runs"
                }
            ),
        );
        if written {
            self.bypass_gate_logged.store(decision, Ordering::Release);
        }
    }

    pub(super) fn start_render(self: &Arc<Self>, ticket: u64) -> Result<(), String> {
        if self.is_capture() {
            return self.start_capture_render(ticket);
        }
        let Some((document, generation)) = self.prepare_apply()? else {
            // Host bypassed this FX: nobody will fetch the audio; settled in `prepare_apply`.
            return Ok(());
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let current = self.clone();
        let job_cancel = cancel.clone();
        let progress_session = self.clone();
        let progress_cancel = cancel.clone();
        // Job start: write ticket, stage and progress together; ticket first, then 0%.
        self.render_ticket.store(ticket, Ordering::Release);
        // This round has a progress source (kept apart from the ticket, which may legally be 0).
        self.render_progress_tracked.store(true, Ordering::Release);
        self.render_stage
            .store(Stage::Preparing.encode(), Ordering::Release);
        self.render_progress_bits
            .store(0.0_f64.to_bits(), Ordering::Release);
        self.render_progress_ticket.store(ticket, Ordering::Release);
        let progress_last = AtomicU64::new(0);
        let progress = hifishifter_kernel::mixdown::ProgressCallback::new(move |value| {
            // Not `submitted`: that is the user-edit ledger; the question is "is my ticket still
            // the current job" (mixing them dropped every callback while the user drew).
            if progress_cancel.load(Ordering::Acquire)
                || progress_session.closed.load(Ordering::Acquire)
                || progress_session.render_ticket.load(Ordering::Acquire) != ticket
            {
                return;
            }
            let value = value.clamp(0.0, 1.0);
            let previous = f64::from_bits(progress_last.load(Ordering::Acquire));
            if value + 1e-6 < previous {
                return;
            }
            progress_last.store(value.to_bits(), Ordering::Release);
            // The stage is read from the progress value: `MixdownProgress::finish()` emits 1.0,
            // and publish (`publish_shared` + `record_prepared`) follows, so 1.0 is exactly the
            // "mix done, job not over" boundary. Multi-owner jobs fold intermediate owners to
            // (i+1)/n < 1.
            let stage = if value >= 1.0 {
                Stage::Publishing
            } else {
                Stage::Synthesizing
            };
            progress_session
                .render_stage
                .store(stage.encode(), Ordering::Release);
            progress_session
                .render_progress_ticket
                .store(ticket, Ordering::Release);
            // Snapshot and events share this source (events may drop, the snapshot re-reads).
            progress_session
                .render_progress_bits
                .store(value.to_bits(), Ordering::Release);
            // Announce only visible jobs (see [`RENDER_VISIBLE_AFTER_MS`]); the snapshot value is
            // always written, events only animate an already lit chip.
            if progress_session.render_visible() {
                progress_session.emit(
                    "playback_rendering_state",
                    json!({"active":true,"progress":value,"target":"background"}),
                );
            }
        });
        let worker = RenderTask::spawn(ticket, generation, cancel, move || {
            document.apply_workspace_edits_with_progress(
                job_cancel.clone(),
                || {
                    !job_cancel.load(Ordering::Acquire)
                        && !current.closed.load(Ordering::Acquire)
                        && current.submitted.load(Ordering::Acquire) == ticket
                        && current.generation.load(Ordering::Acquire) == generation
                        && !document.host_undo.pending.load(Ordering::Acquire)
                },
                Some(progress),
            )
        })?;
        *self.render_task.lock_or_recover() = Some(worker);
        // `pass` is the job ticket: the frontend uses it to reset the previous round's high-water
        // mark. No announce here: most rounds return `Nothing` within milliseconds, so the actor's
        // `announce_visible_render` announces once the task outlives [`RENDER_VISIBLE_AFTER_MS`].
        self.note_render_started();
        Ok(())
    }

    /// Capture-form render: hand the timeline carrying the user curves to the owner's Capture
    /// render preparation. Parameters take effect because the Capture timeline **is** the
    /// authority (no host rebuilds it; see the first branch of `render/input.rs::mix_interleaved`).
    /// The ticket is re-checked afterwards: a parameter edit during rendering voids the result.
    fn start_capture_render(self: &Arc<Self>, ticket: u64) -> Result<(), String> {
        if let Some(error) = self.error.lock_or_recover().clone() {
            return Err(error);
        }
        self.complete_cached_analysis();
        if let Some(error) = self.error.lock_or_recover().clone() {
            return Err(error);
        }
        let Some(owner) = self.capture_owner() else {
            return Err("capture host is gone".into());
        };
        // Settle idle rounds at the door: if the publisher already holds the current version,
        // running would flash `active:true` / `active:false` (ACID Pro: every 100 ms with the
        // playhead outside the material). Honestly record "this generation applied", like the
        // bypass gate of `prepare_apply`. Before `requires_analysis`: "whether to start" precedes
        // "can it start".
        if owner.capture_render_up_to_date(owner.capture_prepare_wants_curves()) {
            self.applied
                .store(self.generation.load(Ordering::Acquire), Ordering::Release);
            self.render_requested.store(false, Ordering::Release);
            self.clear_render_error();
            self.emit_state();
            return Ok(());
        }
        if self.requires_analysis(
            &self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline),
        ) {
            return Err("pitch analysis pending".into());
        }
        let generation = self.generation.load(Ordering::Acquire);
        let cancel = Arc::new(AtomicBool::new(false));
        let current = self.clone();
        let job_cancel = cancel.clone();
        // No progress source for Capture (`capture_prepare_job` takes no callback): report `null`.
        self.render_progress_tracked.store(false, Ordering::Release);
        self.render_stage
            .store(Stage::Idle.encode(), Ordering::Release);
        self.render_progress_bits
            .store(0.0_f64.to_bits(), Ordering::Release);
        let worker = RenderTask::spawn(ticket, generation, cancel, move || {
            owner.capture_prepare_job(job_cancel.clone())?;
            if current.closed.load(Ordering::Acquire) {
                return Ok(ApplyOutcome::Published);
            }
            if current.submitted.load(Ordering::Acquire) != ticket
                || current.generation.load(Ordering::Acquire) != generation
            {
                // A newer edit is waiting and supersedes this result: let the actor re-queue.
                current.request_render();
                return Err("capture render superseded".into());
            }
            Ok(ApplyOutcome::Published)
        })?;
        *self.render_task.lock_or_recover() = Some(worker);
        self.note_render_started();
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn apply(
        &self,
        ticket: u64,
        progress: Option<hifishifter_kernel::mixdown::ProgressCallback>,
    ) -> Result<(), String> {
        let Some((document, _generation)) = self.prepare_apply()? else {
            return Ok(());
        };
        document
            .apply_workspace_edits_with_progress(
                self.analysis_cancel.clone(),
                || {
                    !self.closed.load(Ordering::Acquire)
                        && self.submitted.load(Ordering::Acquire) == ticket
                },
                progress,
            )
            .map(|_| ())
    }

    pub(super) fn render_visible(&self) -> bool {
        self.render_visible_for().is_some()
    }

    /// How long the task has lived past the threshold (`None` = no task or not past it yet);
    /// a duration so the announce log can say how long it lived before being seen, in one read.
    fn render_visible_for(&self) -> Option<Duration> {
        let started = *self.render_started.lock_or_recover();
        let elapsed = started?.elapsed();
        (elapsed >= Duration::from_millis(RENDER_VISIBLE_AFTER_MS)).then_some(elapsed)
    }

    /// Retry interval after an empty round (see `DocumentSession::empty_round_retry`); without
    /// a document (Capture) the session's own cadence applies.
    pub(super) fn empty_round_retry(&self) -> Duration {
        self.document().map_or(RENDER_RETRY_INTERVAL, |document| {
            document.empty_round_retry()
        })
    }

    pub(super) fn note_render_started(&self) {
        #[cfg(any(test, feature = "test-support"))]
        self.render_starts.fetch_add(1, Ordering::AcqRel);
        *self.render_started.lock_or_recover() = Some(Instant::now());
        self.render_announced.store(false, Ordering::Release);
    }

    /// Record "this round's task ended" (call **after** `complete_render` takes the task). One
    /// line is logged only if it was lit: lit/unlit lines and the duration between them tell a
    /// real visible job from a too-short round that should have been blocked by the threshold.
    pub(super) fn note_render_finished(&self) {
        let started = self.render_started.lock_or_recover().take();
        let announced = self.render_announced.swap(false, Ordering::AcqRel);
        if let (Some(started), true) = (started, announced) {
            log::debug!(
                "[render] status chip off after {} ms (ticket={})",
                started.elapsed().as_millis(),
                self.render_ticket.load(Ordering::Acquire),
            );
        }
    }

    /// Announce `active:true` once to the views after the task outlives the threshold (the
    /// actor calls it every round, idempotent); announcing at the entry would flash a pair of
    /// events for every empty round.
    pub(super) fn announce_visible_render(&self) {
        let Some(elapsed) = self.render_visible_for() else {
            return;
        };
        if self.render_announced.swap(true, Ordering::AcqRel) {
            return;
        }
        // The "lit" line pairs with the "unlit" line of `note_render_finished`.
        log::debug!(
            "[render] status chip lit after {} ms (ticket={} stage={})",
            elapsed.as_millis(),
            self.render_ticket.load(Ordering::Acquire),
            self.render_stage_now().as_str().unwrap_or("none"),
        );
        self.emit(
            "playback_rendering_state",
            json!({
                "active":true,
                "progress":self.visible_render_progress(true),
                "target":"background",
                "pass":self.render_ticket.load(Ordering::Acquire),
            }),
        );
    }

    /// The render readings of the status bar: the single criterion shared by `state()` and the
    /// 250 ms snapshot.
    pub(super) fn render_readout(&self) -> RenderReadout {
        let visible = self.render_visible();
        RenderReadout {
            visible,
            progress: self.visible_render_progress(visible),
            stage: self.render_stage_now().as_str(),
            ticket: self.render_ticket.load(Ordering::Acquire),
            serviceable: self.has_serviceable_snapshot(),
        }
    }

    /// Render progress to report in the snapshot (`None` = none). Criteria: `render_ticket != 0`
    /// (Capture has no progress callback, so `null`, not a stuck 0%), `render_progress_ticket ==
    /// render_ticket` (a superseded job must not pose as the current one), and `stage ==
    /// Synthesizing` (between `emit(1.0)` and publish a percentage would be "rendering 100%").
    pub(super) fn visible_render_progress(&self, rendering: bool) -> Option<f64> {
        let ticket = self.render_ticket.load(Ordering::Acquire);
        if !rendering
            || !self.render_progress_tracked.load(Ordering::Acquire)
            || self.render_stage_now() != Stage::Synthesizing
            || self.render_progress_ticket.load(Ordering::Acquire) != ticket
        {
            return None;
        }
        let value = f64::from_bits(self.render_progress_bits.load(Ordering::Acquire));
        value.is_finite().then_some(value)
    }

    pub(super) fn render_stage_now(&self) -> Stage {
        Stage::decode(self.render_stage.load(Ordering::Acquire))
    }

    /// The only writer of `render_error`: the short sentence goes to the status bar, the long
    /// one to the log and `errorDetail`. Deduped by "short sentence changed" (it is written four
    /// times per second by retries).
    pub(super) fn note_render_error(&self, code: RenderErrorCode, short: &str, detail: String) {
        let short = short_render_text(short);
        let changed = {
            let mut slot = self.render_error.lock_or_recover();
            let changed = render_error_is_new(slot.as_deref(), &short);
            *slot = Some(short.clone());
            changed
        };
        *self.render_error_code.lock_or_recover() = Some(code.code());
        *self.render_error_detail.lock_or_recover() = Some(detail.clone());
        if !changed {
            return;
        }
        // gen / ticket / rendering let the next field log answer where rendering stood.
        log::warn!(
            "[state] render-error code={} gen={} ticket={} rendering={} text={:?} detail={:?}",
            code.code(),
            self.generation.load(Ordering::Acquire),
            self.render_ticket.load(Ordering::Acquire),
            self.render_task.lock_or_recover().is_some(),
            short,
            detail,
        );
    }

    /// Clear the render error: all three fields together, never half.
    pub(super) fn clear_render_error(&self) {
        *self.render_error.lock_or_recover() = None;
        *self.render_error_code.lock_or_recover() = None;
        *self.render_error_detail.lock_or_recover() = None;
    }
}
