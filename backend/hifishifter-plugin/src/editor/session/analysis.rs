//! Analysis-domain commands of `EditorSession`: pitch analysis scheduling and baseline refresh,
//! syllable analysis commit, parameter authority steps, auto pitch write, fade readout.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/session/analysis.md

use super::*;
use hifishifter_plugin_core::sync;

enum BeginSyllableAnalysis {
    /// A slow-lane request was created.
    Request(Box<SyllableAnalysisRequest>),
    /// The clip already has a current analysis; the value is ready to reply.
    Current(Value),
    /// An in-flight analysis already owns this clip and this waiter joined it.
    Joined,
}

/// One settled flight, ready to be delivered to its waiters.
struct SettledSyllableFlight {
    waiters: Vec<SyllableAnalysisWaiter>,
    superseded: Vec<SyllableAnalysisWaiter>,
    response: Value,
    ok: bool,
}

fn send_superseded(waiter: &SyllableAnalysisWaiter) {
    waiter.sink.response(json!({
        "version":1,
        "viewId":waiter.sink.view_id,
        "id":waiter.id,
        "ok":false,
        "errorKind":"terminal",
        "errorCode":null,
        "error":"syllable analysis was superseded by a newer request",
    }));
}

fn stamp_response(response: &mut Value, waiter: &SyllableAnalysisWaiter) {
    if let Some(object) = response.as_object_mut() {
        object.insert("viewId".into(), json!(waiter.sink.view_id));
        object.insert("id".into(), json!(waiter.id));
    }
}

fn notify_host_changed(waiter: &SyllableAnalysisWaiter, version: u64) {
    waiter.sink.event(json!({
        "version":1,
        "viewId":waiter.sink.view_id,
        "event":"plugin_host_changed",
        "payload":{"version":version},
    }));
}

impl EditorSession {
    /// Pitch and breath processors need the completed original line; pure mixing / disabled
    /// algorithms are not blocked. Both conditions come from the kernel
    /// (`root_pitch_assembly_pending`, `does_clip_need_processor_render`); roots in
    /// `analysis_abandoned` are subtracted so a stuck analysis cannot block rendering forever.
    pub(super) fn requires_analysis(&self, timeline: &TimelineState) -> bool {
        let abandoned = self.analysis_abandoned.lock_or_recover();
        timeline.params_by_root_track.keys().any(|root| {
            !abandoned.contains(root)
                && hifishifter_kernel::pitch_analysis::analysis::root_pitch_assembly_pending(
                    timeline, root,
                )
                && timeline.clips.iter().any(|clip| {
                    timeline.resolve_root_track_id(&clip.track_id).as_deref() == Some(root.as_str())
                        && hifishifter_kernel::pitch_editing::does_clip_need_processor_render(
                            timeline,
                            clip,
                            clip.start_sec,
                        )
                })
        })
    }

    /// Roots currently waiting for the original line (for the `RetryState` timeout branch).
    /// Lock order: timeline first, then `analysis_abandoned`; compute, drop the timeline lock,
    /// then hand over to the caller.
    pub(super) fn pending_analysis_roots(&self) -> Vec<String> {
        let timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        timeline
            .params_by_root_track
            .keys()
            .filter(|root| {
                hifishifter_kernel::pitch_analysis::analysis::root_pitch_assembly_pending(
                    &timeline, root,
                )
            })
            .cloned()
            .collect()
    }

    /// Assemble on the actor (do not wait for GUI reads / new notifications); consumes the clip
    /// analysis cache only, no neural inference; stays pending until complete.
    pub(super) fn complete_cached_analysis(&self) {
        // Do not fetch the document up front: Capture never has one and must reach the
        // `is_capture()` branch below.
        let roots = {
            let mut timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            // Root state must exist before the first get_param_frames, or completion has no entry.
            let active_roots = timeline
                .clips
                .iter()
                .filter_map(|clip| timeline.resolve_root_track_id(&clip.track_id))
                .collect::<std::collections::BTreeSet<_>>();
            for root in active_roots {
                timeline.ensure_params_for_root(&root);
            }
            // The criterion is the layout key, not "ready": readiness never reverts on a move.
            timeline
                .params_by_root_track
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };
        if roots.is_empty() {
            return;
        }
        let analysis = Mutex::new(self.analysis_timeline());
        {
            let mut timeline = analysis.lock_or_recover();
            if let Some(selected) = timeline.selected_clip_id.clone() {
                if let Some(index) = timeline.clips.iter().position(|clip| clip.id == selected) {
                    let clip = timeline.clips.remove(index);
                    timeline.clips.push(clip);
                }
            }
        }
        for root in &roots {
            hifishifter_kernel::pitch_analysis::maybe_schedule_pitch_orig(&analysis, root);
            hifishifter_kernel::pitch_analysis::maybe_schedule_dyn_orig(
                &analysis,
                root,
                hifishifter_kernel::gain::GainScope::HostOwned,
            );
        }
        let params = analysis.into_inner().unwrap().params_by_root_track;
        // T1 / T7: analysis completion writes only the baseline layer (display comes from
        // synthesis; capture only sees edit-domain deltas, so completion is not a user edit).
        // Capture has no host document: the display timeline is the authority, write directly.
        if self.is_capture() {
            let mut timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            for root in roots {
                let Some(next) = params.get(&root) else {
                    continue;
                };
                let Some(current) = timeline.params_by_root_track.get_mut(&root) else {
                    continue;
                };
                current.pitch_orig = next.pitch_orig.clone();
                if !current.pitch_edit_user_modified {
                    current.pitch_edit = next.pitch_edit.clone();
                }
                current.pitch_orig_key = next.pitch_orig_key.clone();
                // Move the layout key with the curve (see `pitch_ledger`), or the root is `Stale`.
                current.pitch_layout_key = next.pitch_layout_key.clone();
                current.pitch_assembly_partial = next.pitch_assembly_partial;
                current.dyn_orig = next.dyn_orig.clone();
                current.dyn_orig_key = next.dyn_orig_key.clone();
                current.has_pitch_adjustment_active = next.has_pitch_adjustment_active;
            }
            drop(timeline);
            self.publish_timeline_derived();
            // Analysis just landed: these clips' curves are usable for the first time, push them.
            self.emit_clip_pitch_data_if_changed();
            return;
        }
        // Only this session can assemble (ARA `source_path` is a persistent id, not a file
        // path); publish the result with its layout key so `baseline_for` can reuse or rebuild.
        let mut changed = false;
        for root in &roots {
            let Some(next) = params.get(root) else {
                continue;
            };
            // Key absent: analysis not really done, retry next round. Without this gate an
            // `algo = none` track would publish an all-zero baseline and render silence.
            if next.pitch_orig_key.is_none() && next.dyn_orig_key.is_none() {
                continue;
            }
            // The document is only needed from here (Capture returned above).
            let Some(document) = self.document() else {
                return;
            };
            let host_root = root
                .strip_prefix(&self.namespace)
                .unwrap_or(root)
                .to_owned();
            // The layout key comes only from assembly (`RootBaseline::from_params`); never stamp
            // one computed from the current timeline. No key = assembly did not converge: skip.
            if next.pitch_layout_key.is_none() && next.pitch_orig_key.is_some() {
                continue;
            }
            changed |= document.publish_baseline(
                &host_root,
                hifishifter_kernel::editor::param_authority::RootBaseline::from_params(next),
            );
        }
        self.note_analysis_baseline_published(changed);
        // Must follow baseline publish: window coverage depends on the content cache.
        self.emit_clip_pitch_data_if_changed();
    }

    /// Baseline publish wrap-up: refresh the display only if a new baseline was really
    /// published, and never queue a render here (steady state must be a complete no-op, or
    /// `render_requested` becomes a self-exciting loop). The one place that decides
    /// "recompute?" is `publish_timeline_derived`, by content fingerprint.
    pub(super) fn note_analysis_baseline_published(&self, changed: bool) {
        if changed {
            self.revision_bumps_analysis.fetch_add(1, Ordering::Relaxed);
            // A real baseline change = parameter semantics changed (layout changes do not
            // advance `generation`); without this the frontend never re-fetches for pure geometry.
            self.params_revision.fetch_add(1, Ordering::AcqRel);
            self.refresh_display_from_document();
        }
    }

    /// Minimum fade sent this round (`HFS_FADE_TRACE` readout).
    pub(super) fn fade_readout(
        timeline: &TimelineState,
        projection: &crate::editor::workspace::FadeProjection,
    ) -> FadeReadout {
        let mut readout = FadeReadout {
            covered: projection.covered(),
            expected: projection.expected,
            clips: timeline.clips.len(),
            min_in: f64::INFINITY,
            min_out: f64::INFINITY,
            min_auto_in: f64::INFINITY,
            min_auto_out: f64::INFINITY,
        };
        for clip in &timeline.clips {
            readout.min_in = readout.min_in.min(clip.fade_in_sec);
            readout.min_out = readout.min_out.min(clip.fade_out_sec);
            readout.min_auto_in = readout.min_auto_in.min(clip.auto_fade_in_sec);
            readout.min_auto_out = readout.min_auto_out.min(clip.auto_fade_out_sec);
        }
        readout
    }

    /// Two readout lines: how many clips this round covered and the smallest fade sent. Zero
    /// coverage is normal on ARA-only hosts (no native geometry), so only partial coverage is
    /// reported at the higher level.
    pub(super) fn emit_fade_readout(readout: FadeReadout) {
        if readout.covered < readout.expected {
            if readout.covered == 0 {
                log::debug!(
                    "[ara] fade projection: none of the {} clip(s) has host geometry this round; \
                     every clip keeps its published values",
                    readout.expected
                );
            } else {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.fade-projection",
                    format_args!(
                        "[ara] fade projection: {} of {} clip(s) have host geometry this round; \
                         the rest keep their published values",
                        readout.covered, readout.expected
                    ),
                );
            }
        }
        if readout.clips == 0 {
            return;
        }
        // Debug + rate limited (a one-line trace driven by the 20 ms view timer): `min_in` /
        // `min_out` never dropping over a gesture means no zero fade was ever published.
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Debug,
            "ara.fades",
            format_args!(
                "[ara] fades: clips={} min_in={:.3} min_out={:.3} auto={:.3}/{:.3} event=publish",
                readout.clips,
                readout.min_in,
                readout.min_out,
                readout.min_auto_in,
                readout.min_auto_out
            ),
        );
    }

    /// The pitch line was edited: entry of "auto write take pitch". Only the due time is pushed
    /// back (one gesture = one host write, after [`AUTO_PITCH_WRITE_QUIET`]); returns at once
    /// while the switch is off so pending work is never written retroactively.
    pub(super) fn note_pitch_edit(&self, track_id: &str, start_frame: u32, frame_count: u32) {
        if !hifishifter_kernel::config::reaper_auto_take_pitch_write()
            || self.suppress_auto_pitch_write.load(Ordering::Acquire)
        {
            return;
        }
        let end = start_frame.saturating_add(frame_count.max(1));
        let mut state = self.auto_pitch_write.lock_or_recover();
        if let Some(existing) = state.windows.get_mut(track_id) {
            existing.0 = existing.0.min(start_frame);
            existing.1 = existing.1.max(end);
        } else {
            state
                .windows
                .insert(track_id.to_owned(), (start_frame, end));
        }
        state.due = Some(Instant::now() + AUTO_PITCH_WRITE_QUIET);
    }

    pub(in crate::editor) fn note_pitch_edit_of_every_written_clip(&self) {
        if !hifishifter_kernel::config::reaper_auto_take_pitch_write()
            || self.suppress_auto_pitch_write.load(Ordering::Acquire)
        {
            return;
        }
        let mut state = self.auto_pitch_write.lock_or_recover();
        state.sweep = true;
        state.due = Some(Instant::now() + AUTO_PITCH_WRITE_QUIET);
    }

    /// Enter / leave the scope "import is writing parameter lines" (see the field).
    pub(in crate::editor) fn set_suppress_auto_pitch_write(&self, suppress: bool) {
        self.suppress_auto_pitch_write
            .store(suppress, Ordering::Release);
    }

    /// How long the heartbeat may still sleep: `Some` = auto write has a due time (the loop
    /// clamps its sleep to it).
    pub(super) fn auto_pitch_write_wait(&self) -> Option<Duration> {
        let state = self.auto_pitch_write.lock_or_recover();
        if !state.deferred.is_empty() {
            return Some(Duration::ZERO);
        }
        Some(state.due?.saturating_duration_since(Instant::now()))
    }

    /// Drop all pending work (switch off / host unsupported / new timeline). `written` is kept:
    /// it records what the host holds, and clearing it would rewrite the whole project later.
    fn clear_auto_pitch_write(&self) {
        let mut state = self.auto_pitch_write.lock_or_recover();
        state.due = None;
        state.windows.clear();
        state.sweep = false;
        state.deferred.clear();
    }

    /// One service round of "auto write take pitch": write clips whose envelope differs from
    /// the last write back to the host. Runs on the actor heartbeat (serial with parameter
    /// writes). Checks in order: switch off clears pending work; nothing due returns; host
    /// without take-envelope support clears; an unchanged fingerprint skips the clip.
    pub(super) fn service_auto_pitch_write(&self) {
        if !hifishifter_kernel::config::reaper_auto_take_pitch_write() {
            self.clear_auto_pitch_write();
            return;
        }
        {
            let state = self.auto_pitch_write.lock_or_recover();
            let due = state.due.is_some_and(|due| due <= Instant::now());
            if !due && state.deferred.is_empty() {
                return;
            }
        }
        // Only hosts that can really read/write take envelopes (same criterion as the menu).
        let can_write = self.document().is_some_and(|document| {
            document
                .renderer_owners()
                .iter()
                .any(|owner| owner.effective_host_capabilities().take_pitch_bridge)
        });
        if !can_write {
            self.clear_auto_pitch_write();
            return;
        }
        let (mut batch, windows, sweep) = {
            let mut state = self.auto_pitch_write.lock_or_recover();
            state.due = None;
            (
                std::mem::take(&mut state.deferred),
                std::mem::take(&mut state.windows),
                std::mem::replace(&mut state.sweep, false),
            )
        };
        // Merge both batches (`deferred` and the new windows), or the window's edits are lost.
        if !windows.is_empty() || sweep {
            let known: std::collections::HashSet<String> =
                batch.iter().map(|(id, _)| id.clone()).collect();
            for entry in self.auto_pitch_write_candidates(&windows, sweep) {
                if !known.contains(&entry.0) {
                    batch.push(entry);
                }
            }
        }
        if batch.is_empty() {
            return;
        }
        // Per-round cap; the rest goes to the next round (the backlog shrinks every round).
        let deferred = if batch.len() > AUTO_PITCH_WRITE_BATCH {
            batch.split_off(AUTO_PITCH_WRITE_BATCH)
        } else {
            Vec::new()
        };
        let clip_ids: Vec<String> = batch.iter().map(|(id, _)| id.clone()).collect();
        let request = json!({ "clipIds": clip_ids, "auto": true });
        // On failure give up this round: re-queuing would retry a doomed action every 100 ms;
        // the next pitch edit re-arms.
        let report = match crate::editor::commands::export_host_take_pitch(self, &request) {
            Ok(report) => report,
            Err(error) => {
                log::warn!("[pitch] auto take-pitch write failed: {error}");
                return;
            }
        };
        let unresolved: std::collections::HashSet<String> = report
            .get("unresolved")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let mut written = 0usize;
        {
            let mut state = self.auto_pitch_write.lock_or_recover();
            for (id, fingerprint) in batch {
                // Record only what was really converted; the rest retries on the next edit.
                if !unresolved.contains(&id) {
                    state.written.insert(id, fingerprint);
                    written += 1;
                }
            }
            state.deferred = deferred;
            // Leave a gap so render and GUI commands can interleave.
            if !state.deferred.is_empty() {
                state.due = Some(Instant::now() + AUTO_PITCH_WRITE_SLICE_GAP);
            }
        }
        if written > 0 {
            // `envelope_only` counts envelope-only writes (no item rebuild; evidence for WP-40).
            let envelope_only = report
                .get("envelopeOnly")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let item_updates = report
                .get("itemUpdates")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            log::info!(
                "[pitch] auto-wrote the take pitch envelope of {written} clip(s) (envelope_only={envelope_only}, item_updates={item_updates})"
            );
        }
    }

    /// Per-clip fingerprint of the envelope that would be written now; picks the clips that
    /// differ from the last write. Computed under the timeline lock; commands (host access) are
    /// issued outside it and must never hold it.
    fn auto_pitch_write_candidates(
        &self,
        windows: &HashMap<String, (u32, u32)>,
        sweep: bool,
    ) -> Vec<(String, u64)> {
        let written = self.auto_pitch_write.lock_or_recover().written.clone();
        let timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let frame_period_ms = timeline.frame_period_ms().max(0.1);
        let policy = hifishifter_kernel::pitch_editing::take_pitch_fill_policy(frame_period_ms);
        // Track id (maybe a child) -> root track: windows are keyed by root track.
        let mut ranges: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        for (track, range) in windows {
            let root = timeline
                .resolve_root_track_id(track)
                .unwrap_or_else(|| track.clone());
            ranges
                .entry(root)
                .or_default()
                .push((range.0 as usize, range.1 as usize));
        }
        let mut candidates = Vec::new();
        let mut live: std::collections::HashSet<String> = std::collections::HashSet::new();
        for clip in &timeline.clips {
            live.insert(clip.id.clone());
            let Some(root) = timeline.resolve_root_track_id(&clip.track_id) else {
                continue;
            };
            let involved = if sweep {
                // Undo / redo: rewrite only clips we have written.
                written.contains_key(&clip.id)
            } else {
                let (start, end) = hifishifter_kernel::frame_grid::clip_frame_window(
                    clip.start_sec,
                    clip.length_sec,
                    frame_period_ms,
                );
                ranges.get(&root).is_some_and(|ranges| {
                    ranges.iter().any(|(from, to)| start < *to && *from < end)
                })
            };
            if !involved {
                continue;
            }
            let fingerprint =
                auto_pitch_write_fingerprint(&timeline, clip, &policy, frame_period_ms);
            if written.get(&clip.id).copied() != Some(fingerprint) {
                candidates.push((clip.id.clone(), fingerprint));
            }
        }
        drop(timeline);
        // Self-limiting: forget deleted clips; if undo revives one it is correctly "unwritten".
        self.auto_pitch_write
            .lock_or_recover()
            .written
            .retain(|id, _| live.contains(id));
        candidates
    }

    /// Freeze one batch in the caller's original order as owned snapshots and register the
    /// requests as in flight. Authorization (`check_source`) must pass here on the actor, since
    /// workers cannot read `reverse_paths` / `display_waveforms`; the commit gate re-checks
    /// Clip/Take/source identity. Order is kept by slots.
    pub(in crate::editor) fn begin_syllable_analysis_batch(
        &self,
        clip_ids: &[String],
        id: u64,
        sink: &UiSink,
    ) -> Result<Vec<SyllableBatchSlot>, String> {
        let mut slots = Vec::with_capacity(clip_ids.len());
        for clip_id in clip_ids {
            slots.push(
                match self.begin_syllable_analysis_waiter(clip_id, id, sink, true)? {
                    BeginSyllableAnalysis::Request(request) => SyllableBatchSlot::Request(request),
                    BeginSyllableAnalysis::Current(value) => SyllableBatchSlot::Immediate(value),
                    BeginSyllableAnalysis::Joined => SyllableBatchSlot::AlreadyRunning {
                        clip_id: clip_id.clone(),
                    },
                },
            );
        }
        Ok(slots)
    }

    fn begin_syllable_analysis_waiter(
        &self,
        clip_id: &str,
        id: u64,
        sink: &UiSink,
        batch: bool,
    ) -> Result<BeginSyllableAnalysis, String> {
        let timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip = timeline
            .clips
            .iter()
            .find(|clip| clip.id == clip_id)
            .ok_or("clip_not_found")?;
        let take = clip.active_take();
        let key = (clip.id.clone(), take.id.clone());
        let source_path = take
            .source_path
            .clone()
            .or_else(|| clip.source_path.clone())
            .ok_or("source_not_authorized")?;
        // The worker decodes the file, so "not yet authorized" cannot mean "wait": only Ready.
        match self.check_source(&source_path) {
            SourceCheck::Ready => {}
            SourceCheck::NotYetAuthorized => return Err("source_not_ready".into()),
            SourceCheck::Denied => return Err("source_not_authorized".into()),
        }
        let frame_period_ms = timeline.frame_period_ms().max(0.1);
        let source_digest = syllable_source_digest(&source_path, take, frame_period_ms);
        let audible_window = clip_audible_window(clip);
        if let Some(analysis) = take
            .syllable_analysis
            .as_ref()
            .filter(|a| a.is_current_for_window(&source_digest, audible_window))
        {
            let mut value =
                Self::syllable_reply(clip_id, &take.id, Some(analysis), audible_window)?;
            if let Some(root) = timeline.resolve_root_track_id(&clip.track_id) {
                let edits = timeline
                    .params_by_root_track
                    .get(&root)
                    .map(|params| params.param_block_edits.clone())
                    .unwrap_or_default();
                if let Ok(view) = hifishifter_kernel::param_blocks::compose_param_block_view(
                    &timeline,
                    &root,
                    &edits,
                    timeline.frame_period_ms(),
                ) {
                    value["rootTrackId"] = json!(root);
                    value["blockLayout"] = json!(view);
                }
            }
            return Ok(BeginSyllableAnalysis::Current(value));
        }
        {
            let mut flights = self.syllable_flights.lock_or_recover();
            if let Some(flight) = flights.get_mut(&key) {
                let already_waiting = flight
                    .waiters
                    .iter()
                    .any(|waiter| waiter.id == id && waiter.sink.view_id == sink.view_id);
                if already_waiting {
                    return Ok(BeginSyllableAnalysis::Joined);
                }
                // A single request may share an in-flight task; a batch needs its own commit
                // gate (the frontend waits for the whole results array).
                if !batch
                    && flight.source_path == source_path
                    && flight.source_digest == source_digest
                {
                    flight.waiters.push(SyllableAnalysisWaiter {
                        id,
                        sink: sink.clone(),
                        batch,
                    });
                    return Ok(BeginSyllableAnalysis::Joined);
                }
                // Source changed while an old snapshot is in flight (or a batch took over):
                // drop the old record (its commit fails the identity check) and re-freeze;
                // the last request wins.
                if let Some(old) = flights.remove(&key) {
                    self.superseded_syllables
                        .lock_or_recover()
                        .entry(key.clone())
                        .or_default()
                        .extend(old.waiters);
                }
            }
        }
        let (window_start, window_end) = audible_window;
        let mut snapshot = TimelineState::default();
        snapshot.bpm = timeline.bpm;
        snapshot.project_sec = timeline.project_sec;
        // Computation needs only the clip's geometry and source, not the whole track table.
        snapshot.tracks.clear();
        let mut frozen = clip.clone();
        frozen.normalize_takes();
        snapshot.clips = vec![frozen];
        let request = SyllableAnalysisRequest {
            clip_id: clip.id.clone(),
            take_id: take.id.clone(),
            source_path,
            source_digest,
            frame_period_ms,
            root_track_id: timeline
                .resolve_root_track_id(&clip.track_id)
                .unwrap_or_default(),
            source_window: (window_start.min(window_end), window_start.max(window_end)),
            snapshot,
        };
        self.syllable_flights.lock_or_recover().insert(
            key,
            SyllableAnalysisFlight {
                source_path: request.source_path.clone(),
                source_digest: request.source_digest.clone(),
                waiters: vec![SyllableAnalysisWaiter {
                    id,
                    sink: sink.clone(),
                    batch,
                }],
            },
        );
        Ok(BeginSyllableAnalysis::Request(Box::new(request)))
    }

    /// Drop all in-flight analysis waiters with a diagnosable terminal reply (session close,
    /// document destroyed, source authorization revoked); the slow lane may take tens of
    /// seconds and the frontend promise must not wait. It also stops UI auto-retry.
    pub(in crate::editor) fn fail_pending_syllable_analyses(&self, error: &str) {
        let waiters = self
            .syllable_flights
            .lock_or_recover()
            .drain()
            .flat_map(|(_, flight)| flight.waiters)
            .chain(
                self.superseded_syllables
                    .lock_or_recover()
                    .drain()
                    .flat_map(|(_, waiters)| waiters),
            )
            .collect::<Vec<_>>();
        // A batch registers a waiter on every clip's flight; reply to it only once.
        let mut seen = std::collections::HashSet::new();
        let waiters = waiters
            .into_iter()
            .filter(|waiter| seen.insert((waiter.id, waiter.sink.view_id.clone())))
            .collect::<Vec<_>>();
        let kind = crate::editor::classify_error(error);
        let code = crate::editor::errors::terminal_error_code(error);
        for waiter in waiters {
            waiter.sink.response(json!({
                "version":1,
                "viewId":waiter.sink.view_id,
                "id":waiter.id,
                "ok":false,
                "errorKind":kind,
                "errorCode":code,
                "error":error,
            }));
        }
    }

    /// Commit a syllable analysis: re-check identity, fill the visible window, write the active
    /// Take. Every request gets exactly one terminal reply (superseded waiters get "superseded").
    /// Not on the user undo stack: analysis is a recomputable cache, not an edit.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn commit_syllable_analysis(&self, completion: SyllableAnalysisCompletion) {
        if self.closed.load(Ordering::Acquire) {
            self.fail_pending_syllable_analyses(&crate::editor::errors::DOCUMENT_CLOSED.error());
            return;
        }
        let SyllableAnalysisCompletion { request, result } = completion;
        let Some(settled) = self.settle_syllable_flight(&request, result, true) else {
            return;
        };
        for waiter in settled.superseded {
            send_superseded(&waiter);
        }
        for waiter in settled.waiters {
            let mut response = settled.response.clone();
            stamp_response(&mut response, &waiter);
            waiter.sink.response(response);
            if settled.ok {
                notify_host_changed(&waiter, self.host_version.load(Ordering::Acquire));
            }
        }
    }

    /// Commit a whole batch. Every slot is settled through the same identity
    /// gate as a single request; the block view is composed **once per root**
    /// after all writes, and the caller gets one response with one result per
    /// requested clip.
    pub(super) fn commit_syllable_analysis_batch(
        &self,
        batch_id: u64,
        batch_sink: &UiSink,
        batched: bool,
        slots: Vec<SyllableBatchSlot>,
        mut results: std::vec::IntoIter<Result<Value, String>>,
    ) {
        if self.closed.load(Ordering::Acquire) {
            self.fail_pending_syllable_analyses(&crate::editor::errors::DOCUMENT_CLOSED.error());
            return;
        }
        let mut values = Vec::with_capacity(slots.len());
        let mut roots: Vec<(String, f64)> = Vec::new();
        // Batch waiters sit on several flights; reply "superseded" only once.
        let mut notified_superseded = std::collections::HashSet::new();
        for slot in slots {
            let request = match slot {
                SyllableBatchSlot::Immediate(value) => {
                    values.push(value);
                    continue;
                }
                SyllableBatchSlot::AlreadyRunning { clip_id } => {
                    values.push(json!({
                        "clipId": clip_id,
                        "analyzed": false,
                        "error": "analysis_already_running",
                    }));
                    continue;
                }
                SyllableBatchSlot::Request(request) => *request,
            };
            let result = results
                .next()
                .unwrap_or_else(|| Err("analysis_missing".into()));
            let Some(settled) = self.settle_syllable_flight(&request, result, false) else {
                values.push(json!({
                    "clipId": request.clip_id,
                    "analyzed": false,
                    "error": "syllable analysis was superseded by a newer request",
                }));
                continue;
            };
            for waiter in settled.superseded {
                if notified_superseded.insert((waiter.id, waiter.sink.view_id.clone())) {
                    send_superseded(&waiter);
                }
            }
            for waiter in settled.waiters {
                if waiter.batch {
                    continue;
                }
                let mut response = settled.response.clone();
                stamp_response(&mut response, &waiter);
                waiter.sink.response(response);
                if settled.ok {
                    notify_host_changed(&waiter, self.host_version.load(Ordering::Acquire));
                }
            }
            let value = settled.response["value"].clone();
            if settled.ok {
                if let Some(root) = value["rootTrackId"].as_str() {
                    if !roots.iter().any(|(known, _)| known == root) {
                        roots.push((root.to_owned(), request.frame_period_ms));
                    }
                }
                values.push(value);
            } else {
                values.push(json!({
                    "clipId": request.clip_id,
                    "analyzed": false,
                    "error": settled.response["error"].clone(),
                }));
            }
        }
        for (root, frame_period_ms) in roots {
            let mut timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            match Self::publish_param_block_view_locked(&mut timeline, &root, frame_period_ms) {
                Ok(view) => {
                    drop(timeline);
                    self.emit(
                        "param_block_view_updated",
                        json!({"rootTrackId":root,"view":view}),
                    );
                }
                Err(error) => {
                    log::warn!("batch syllable analysis could not publish block view: {error}");
                }
            }
        }
        let value = if batched {
            json!({"results":values})
        } else {
            values.into_iter().next().unwrap_or(Value::Null)
        };
        batch_sink.response(json!({
            "version":1,
            "viewId":batch_sink.view_id,
            "id":batch_id,
            "ok":true,
            "value":value,
        }));
    }

    /// Remove the flight, commit the value, and build the response template.
    /// Returns None when there is no active flight (the request was superseded).
    fn settle_syllable_flight(
        &self,
        request: &SyllableAnalysisRequest,
        result: Result<Value, String>,
        publish_view: bool,
    ) -> Option<SettledSyllableFlight> {
        let key = (request.clip_id.clone(), request.take_id.clone());
        let superseded_waiters = self
            .superseded_syllables
            .lock_or_recover()
            .remove(&key)
            .unwrap_or_default();
        let flight = match self.syllable_flights.lock_or_recover().remove(&key) {
            Some(flight) => flight,
            None => {
                let stale_waiters = superseded_waiters
                    .into_iter()
                    .filter(|waiter| {
                        // The new request's waiter stays in the active flight; reply only to the
                        // replaced batch, so one id never gets two terminal replies.
                        !self
                            .syllable_flights
                            .lock_or_recover()
                            .get(&key)
                            .is_some_and(|active| {
                                active.waiters.iter().any(|current| {
                                    current.id == waiter.id
                                        && current.sink.view_id == waiter.sink.view_id
                                })
                            })
                    })
                    .collect::<Vec<_>>();
                return Some(SettledSyllableFlight {
                    waiters: Vec::new(),
                    superseded: stale_waiters,
                    response: json!({
                        "version":1,
                        "viewId":"", "id":0,
                        "ok":false,
                        "errorKind":"terminal",
                        "errorCode":null,
                        "error":"syllable analysis was superseded by a newer request",
                    }),
                    ok: false,
                });
            }
        };
        let outcome = match result {
            Err(error) => Err(format!("analysis_failed: {error}")),
            Ok(value) => self.commit_syllable_value_with(request, value, publish_view),
        };
        let (ok, value, error) = match outcome {
            Ok(value) => (true, value, None),
            Err(error) => (false, Value::Null, Some(error)),
        };
        // A stale identity is not "backend busy": mark it terminal so the frontend stops retrying.
        let stale = error
            .as_deref()
            .is_some_and(|message| message.contains(STALE_SYLLABLE_ANALYSIS));
        let response = if ok {
            json!({
                "version":1,
                "viewId":"", "id":0,
                "ok":true,
                "value":value,
            })
        } else {
            let error = error.unwrap_or_else(|| "analysis_failed".into());
            let kind = if stale {
                "terminal"
            } else {
                crate::editor::classify_error(&error)
            };
            json!({
                "version":1,
                "viewId":"", "id":0,
                "ok":false,
                "errorKind":kind,
                "errorCode":crate::editor::errors::terminal_error_code(&error),
                "error":error,
            })
        };
        Some(SettledSyllableFlight {
            waiters: flight.waiters,
            superseded: superseded_waiters,
            response,
            ok,
        })
    }

    /// Validate and write an analysis result; any identity change voids it, never overwriting.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn commit_syllable_value(
        &self,
        request: &SyllableAnalysisRequest,
        value: Value,
    ) -> Result<Value, String> {
        self.commit_syllable_value_with(request, value, true)
    }

    /// Same commit gate, optionally deferring the (expensive) block-view
    /// composition to the caller. Batch analysis commits every clip first and
    /// composes each root **once** at the end; a per-clip compose would make
    /// opening the block layer O(clips x visible blocks) again.
    pub(super) fn commit_syllable_value_with(
        &self,
        request: &SyllableAnalysisRequest,
        value: Value,
        publish_view: bool,
    ) -> Result<Value, String> {
        if self.closed.load(Ordering::Acquire) {
            return Err("editor session closed".into());
        }
        let parsed: SyllableAnalysisWorkerResult = serde_json::from_value(value)
            .map_err(|error| format!("invalid syllable analysis result: {error}"))?;
        if parsed.clip_id != request.clip_id || parsed.take_id != request.take_id {
            return Err(STALE_SYLLABLE_ANALYSIS.into());
        }
        // An empty algorithm name / bad version would keep `is_current` false forever (endless
        // re-analysis): drop it at the commit gate.
        if parsed.algorithm.is_empty()
            || parsed.algorithm_version == 0
            || parsed.source_spans_sec.len() > 20000
        {
            return Err("invalid syllable analysis result".into());
        }
        let (current_source, digest) = {
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let clip = timeline
                .clips
                .iter()
                .find(|clip| clip.id == request.clip_id)
                .ok_or_else(|| format!("{STALE_SYLLABLE_ANALYSIS}: clip removed"))?;
            if clip.active_take().id != request.take_id {
                return Err(format!("{STALE_SYLLABLE_ANALYSIS}: active take changed"));
            }
            let current_source = clip
                .active_take()
                .source_path
                .as_deref()
                .or(clip.source_path.as_deref())
                .ok_or_else(|| format!("{STALE_SYLLABLE_ANALYSIS}: source removed"))?
                .to_owned();
            let digest = syllable_source_digest(
                &current_source,
                clip.active_take(),
                request.frame_period_ms,
            );
            (current_source, digest)
        };
        if current_source != request.source_path {
            return Err(format!("{STALE_SYLLABLE_ANALYSIS}: source changed"));
        }
        if digest != request.source_digest {
            return Err(format!("{STALE_SYLLABLE_ANALYSIS}: source digest changed"));
        }
        let spans = parsed.source_spans_sec.clone();
        if !parsed.analyzed || spans.is_empty() {
            // No voiced span detected: keep the existing cache (the frontend falls back to the
            // whole clip) so one FCPE miss cannot wipe saved blocks.
            return Self::syllable_reply(
                &request.clip_id,
                &request.take_id,
                None,
                request.source_window,
            );
        }
        let analysis = hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis {
            algorithm: parsed.algorithm,
            algorithm_version: parsed.algorithm_version,
            source_digest: request.source_digest.clone(),
            source_spans_sec: spans,
            analyzed_window_sec: parsed.analyzed_window_sec,
        };
        let mut timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == request.clip_id)
            .ok_or_else(|| format!("{STALE_SYLLABLE_ANALYSIS}: clip removed"))?;
        let take = clip
            .takes
            .iter_mut()
            .find(|take| take.id == request.take_id)
            .ok_or_else(|| format!("{STALE_SYLLABLE_ANALYSIS}: take removed"))?;
        if analysis.algorithm == hifishifter_kernel::game_onnx::GAME_ALGORITHM {
            let (a, b) = (request.source_window.0, request.source_window.1);
            hifishifter_kernel::param_blocks::merge_game_baseline(
                &mut take.game_block_baseline,
                &analysis.algorithm,
                analysis.algorithm_version,
                [a.min(b), a.max(b)],
                &analysis.source_spans_sec,
            );
        }
        take.syllable_analysis = Some(analysis.clone());
        let current_clip = clip.clone();
        let root = timeline
            .resolve_root_track_id(&current_clip.track_id)
            .unwrap_or_else(|| request.root_track_id.clone());
        let mut reply = Self::syllable_reply(
            &request.clip_id,
            &request.take_id,
            Some(&analysis),
            request.source_window,
        )?;
        reply["rootTrackId"] = json!(root);
        if publish_view {
            let view = Self::publish_param_block_view_locked(
                &mut timeline,
                &root,
                request.frame_period_ms,
            )?;
            reply["blockLayout"] = json!(view);
        }
        // Never take document.edits while holding self.timeline: workspace
        // projection uses edits -> timeline order. Keep the same lock order here
        // and update only the committed Take after releasing the timeline.
        drop(timeline);
        if let Some(document) = self.document() {
            let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
            edits.take_syllables.insert(
                crate::state_channel::TakeSyllableKey {
                    clip_id: request
                        .clip_id
                        .strip_prefix(&self.namespace)
                        .unwrap_or(&request.clip_id)
                        .to_owned(),
                    take_id: request
                        .take_id
                        .strip_prefix(&self.namespace)
                        .unwrap_or(&request.take_id)
                        .to_owned(),
                },
                analysis.clone(),
            );
        }
        // Syllable boundaries are metadata: publish them without invalidating
        // the entire project's audio render after every completed Clip.
        self.syllable_revision.fetch_add(1, Ordering::AcqRel);
        self.mark_metadata_dirty();
        let mut event = reply.clone();
        event["sourcePath"] = json!(request.source_path);
        self.emit("clip_syllables_updated", event);
        if publish_view {
            let view = reply["blockLayout"].clone();
            if !view.is_null() {
                self.emit(
                    "param_block_view_updated",
                    json!({"rootTrackId":root,"view":view}),
                );
            }
        }
        Ok(reply)
    }

    /// Compose and store the block view for one root. The caller holds the
    /// timeline lock; batching uses this to publish exactly one view per root
    /// after every clip of the batch has been written.
    pub(super) fn publish_param_block_view_locked(
        timeline: &mut TimelineState,
        root: &str,
        frame_period_ms: f64,
    ) -> Result<Value, String> {
        let edits = timeline
            .params_by_root_track
            .get(root)
            .map(|params| params.param_block_edits.clone())
            .unwrap_or_default();
        let view = hifishifter_kernel::param_blocks::compose_param_block_view(
            timeline,
            root,
            &edits,
            frame_period_ms,
        )?;
        timeline.ensure_params_for_root(root);
        if let Some(params) = timeline.params_by_root_track.get_mut(root) {
            params.param_block_view = Some(view.clone());
        }
        Ok(json!(view))
    }

    fn syllable_reply(
        clip_id: &str,
        take_id: &str,
        analysis: Option<&hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis>,
        window: (f64, f64),
    ) -> Result<Value, String> {
        Ok(crate::editor::syllable_reply::syllable_reply_payload(
            clip_id, take_id, analysis, window,
        ))
    }

    /// Analysis snapshot of the session timeline. `compose_enabled` is deliberately not forced:
    /// the cache key includes it, and forcing made the analysis key differ from the session's,
    /// clearing `pitch_orig_key` forever. The kernel gate (`assembly_gate_open`) now covers
    /// hand-drawn curves, so both views derive the same key.
    pub(super) fn analysis_timeline(&self) -> TimelineState {
        let timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone();
        // No `clip_ids` filter: `self.timeline` is already this instance's projection, and both
        // projections must consume the same set (kernel `pitch_source_projection`) or their keys
        // differ and every fetch re-assembles. Reversed clips take part: analysis reads the
        // forward full source and reversal happens at assembly (`ReversePolicy::Materialize`).
        timeline
    }

    /// Reference-curve identity `(geometry_key, emit_seq)` of a clip, sharing one sequence space
    /// with pushes: unchanged geometry/content reuses the last identity (no allocation), changed
    /// takes a new sequence; fetches therefore always return the current generation.
    pub(crate) fn clip_pitch_emit_identity(
        &self,
        clip: &hifishifter_kernel::state::Clip,
    ) -> (u64, u64) {
        let key = hifishifter_kernel::pitch_clip::clip_pitch_emit_key(clip);
        let mut emitted = self.emitted_clip_pitch.lock_or_recover();
        if let Some(entry) = emitted.get(&clip.id) {
            if entry.key == key {
                return (key, entry.seq);
            }
        }
        let seq = self.clip_pitch_emit_seq.fetch_add(1, Ordering::AcqRel) + 1;
        emitted.insert(
            clip.id.clone(),
            crate::editor::session::EmittedClipPitch {
                key,
                seq,
                // Identity record only; the push path overwrites with the full entry.
                source_window: [clip.start_sec.max(0.0); 2],
            },
        );
        (key, seq)
    }

    /// Push this round's changed reference curves to the frontend in one event (the plugin must
    /// push; the criterion is shared with the app, `clip_pitch_data_needs_emit`).
    pub(super) fn emit_clip_pitch_data_if_changed(&self) -> bool {
        let (payloads, built, unchanged, misses) = {
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let fp = timeline.frame_period_ms();
            let mut previous = self.emitted_clip_pitch.lock_or_recover();
            let mut seq = self.clip_pitch_emit_seq.load(Ordering::Acquire);
            let (payloads, next, misses) =
                plan_clip_pitch_emit(&timeline, &previous, fp, &mut seq, |clip| {
                    hifishifter_kernel::pitch_clip::build_clip_pitch_curve(&timeline, clip, fp)
                });
            self.clip_pitch_emit_seq.store(seq, Ordering::Release);
            *previous = next;
            // built = curves built and sent; unchanged = reused identity; missed = content cache
            // not ready, retried next round.
            let built = payloads.len();
            let unchanged = timeline.clips.len().saturating_sub(built + misses);
            (payloads, built, unchanged, misses)
        };
        hifishifter_kernel::pass_summary!(
            "pitch:emit",
            built = built,
            unchanged = unchanged,
            missed = misses,
        );
        if payloads.is_empty() {
            return false;
        }
        let count = payloads.len();
        let value = serde_json::json!({
            "payloads": payloads
                .into_iter()
                .map(|(curve, geometry_key, emit_seq)| {
                    serde_json::json!({
                        "clip_id": curve.clip_id,
                        "curve_start_sec": curve.curve_start_sec,
                        "source_window_sec": curve.source_window_sec,
                        "midi_curve": curve.midi_curve,
                        "frame_period_ms": curve.frame_period_ms,
                        "geometry_key": geometry_key,
                        "emit_seq": emit_seq,
                    })
                })
                .collect::<Vec<_>>(),
        });
        self.emit("clip_pitch_data", value);
        log::debug!("[pitch:emit] pushed {count} clip curve(s) in one event");
        true
    }

    /// Cancellable / joinable analysis; each session owns its workers, no global generation.
    pub(super) fn schedule_analysis(&self) {
        if self.closed.load(Ordering::Acquire) || !self.loaded.lock_or_recover().initialized {
            return;
        }
        // Content generation is decided by the publisher (`crate::state::ClipContentIdentity`),
        // not here: a changed content changes the key and the cache misses naturally.
        let mut workers = self.analysis_workers.lock_or_recover();
        let mut pending = Vec::new();
        for worker in workers.drain(..) {
            if worker.is_finished() {
                let _ = worker.join();
            } else {
                pending.push(worker);
            }
        }
        pending.extend(
            hifishifter_kernel::pitch_clip::schedule_clip_pitch_jobs_scoped(
                &self.analysis_timeline(),
                &self.analysis_sender,
                self.analysis_cancel.clone(),
            ),
        );
        *workers = pending;
    }

    /// Whether an analysis worker is still running (distinguishes "in flight" from "will never
    /// produce"; combine with a time cap).
    pub(super) fn analysis_in_flight(&self) -> bool {
        self.analysis_workers
            .lock_or_recover()
            .iter()
            .any(|worker| !worker.is_finished())
    }

    pub(super) fn refresh_analysis(&self) -> bool {
        let updates = self
            .analysis_updates
            .lock_or_recover()
            .try_iter()
            .collect::<Vec<_>>();
        let mut roots = std::collections::BTreeSet::new();
        {
            let mut timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            for update in updates {
                if let hifishifter_kernel::engine_command::EngineCommand::ClipPitchReady {
                    clip_id,
                } = update
                {
                    if let Some(clip) = timeline.clips.iter().find(|c| c.id == clip_id) {
                        if let Some(root) = timeline.resolve_root_track_id(&clip.track_id) {
                            roots.insert(root);
                        }
                    }
                }
            }
            for root in &roots {
                if let Some(params) = timeline.params_by_root_track.get_mut(root) {
                    // "Needs re-assembly" is not expressed by the content key (see
                    // `OriginalPitchState`): drop only the layout key, not the whole root line.
                    if params.pitch_orig_key.is_some() && !params.pitch_orig.is_empty() {
                        // Curve kept, layout key dropped: derived state is `Stale`.
                        hifishifter_kernel::editor::pitch_ledger::invalidate_layout(params);
                    } else {
                        // Never assembled: content key stays empty, `Absent`, the gate waits.
                        params.pitch_orig_key = None;
                    }
                    params.dyn_orig_key = None;
                }
            }
        }
        if roots.is_empty() {
            return false;
        }
        self.complete_cached_analysis();
        // Cold restore has no local generation; completion must still re-apply the original line.
        true
    }

    /// Per-clip plugin-private state the host cannot express: syllable cache + MIDI role /
    /// preview. One entry because both must be re-seeded after every timeline rebuild (first
    /// load, late audio, inventory geometry refresh); separate calls would miss a path.
    pub(super) fn restore_plugin_clip_state(
        &self,
        edits: &crate::state_channel::EditState,
        timeline: &mut TimelineState,
    ) {
        self.restore_take_syllables(edits, timeline);
        edits.apply_midi_settings(timeline);
    }

    pub(super) fn restore_take_syllables(
        &self,
        edits: &crate::state_channel::EditState,
        timeline: &mut TimelineState,
    ) {
        let frame_period_ms = timeline.frame_period_ms();
        for clip in &mut timeline.clips {
            let canonical_id = clip.id.strip_prefix(&self.namespace).unwrap_or(&clip.id);
            let window = clip_audible_window(clip);
            for take in &mut clip.takes {
                let key = crate::state_channel::TakeSyllableKey {
                    clip_id: canonical_id.to_owned(),
                    take_id: take
                        .id
                        .strip_prefix(&self.namespace)
                        .unwrap_or(&take.id)
                        .to_owned(),
                };
                let legacy = crate::state_channel::TakeSyllableKey {
                    clip_id: clip.id.clone(),
                    take_id: take.id.clone(),
                };
                let source = take
                    .source_path
                    .as_deref()
                    .or(clip.source_path.as_deref())
                    .unwrap_or_default();
                let digest = syllable_source_digest(source, take, frame_period_ms);
                // Persisted authority first; validate source identity and window.
                take.syllable_analysis = edits
                    .take_syllables
                    .get(&key)
                    .or_else(|| edits.take_syllables.get(&legacy))
                    .or(take.syllable_analysis.as_ref())
                    .filter(|a| a.is_current_for_window(&digest, window))
                    .cloned();
            }
        }
    }

    /// Re-assemble the original line right after a geometry transaction (do not wait for GUI
    /// polling): geometry transactions are the only producer of "layout changed". Goes through
    /// `refresh_analysis_baseline_for_root` per root, which already maps namespaces, assembles
    /// and publishes the document baseline.
    pub(super) fn reassemble_pitch_after_geometry(
        &self,
        roots: &std::collections::BTreeSet<String>,
    ) {
        if roots.is_empty() {
            return;
        }
        let started = std::time::Instant::now();
        for host_root in roots {
            self.refresh_analysis_baseline_for_root(host_root, "pitch");
        }
        let elapsed = started.elapsed();
        let frames = {
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            timeline.target_param_frames(timeline.frame_period_ms())
        };
        // Normal rounds take tens of microseconds to milliseconds; over 8 ms means a big root
        // or a mass cache miss.
        let level = if elapsed.as_millis() >= 8 {
            log::Level::Warn
        } else {
            log::Level::Debug
        };
        hifishifter_kernel::log_limiter::emit_limited_key(
            level,
            "pitch.assemble.geometry",
            format_args!(
                "[pitch:assemble] reason=geometry roots={} frames={frames} elapsed_ms={}",
                roots.len(),
                elapsed.as_millis()
            ),
        );
    }

    /// Make sure the analysis baseline is re-assembled for the current clip layout before
    /// parameters are read. Analysis is cached per source file, so only a synchronous assembly
    /// runs (no F0 re-run); the baseline is published only when the result changes.
    pub(super) fn refresh_analysis_baseline_for_root(&self, host_root: &str, param: &str) {
        if param != "pitch" && param != "dyn" {
            return;
        }
        let preferred = format!("{}{host_root}", self.namespace);
        let root = {
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            if timeline.tracks.iter().any(|track| track.id == preferred) {
                preferred
            } else if timeline.tracks.iter().any(|track| track.id == host_root) {
                host_root.to_owned()
            } else {
                return;
            }
        };
        // The three keys are the whole identity of this baseline; if unchanged return early
        // (the full `TrackParamsState` clone below scales with project length).
        let identity = |timeline: &hifishifter_kernel::state::TimelineState| {
            timeline.params_by_root_track.get(&root).map(|params| {
                (
                    params.pitch_orig_key.clone(),
                    params.pitch_layout_key.clone(),
                    params.dyn_orig_key.clone(),
                )
            })
        };
        let before = {
            identity(
                &self
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline),
            )
        };
        if param == "pitch" {
            hifishifter_kernel::pitch_analysis::maybe_schedule_pitch_orig(&self.timeline, &root);
        }
        if param == "dyn" {
            hifishifter_kernel::pitch_analysis::maybe_schedule_dyn_orig(
                &self.timeline,
                &root,
                hifishifter_kernel::gain::GainScope::HostOwned,
            );
        }
        let after = {
            identity(
                &self
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline),
            )
        };
        let Some((pitch_key, layout_key, dyn_key)) = after.as_ref() else {
            return;
        };
        // Skip only if the timeline baseline is unchanged **and** the document already holds it
        // (cold restore: timeline keys right, document table empty).
        let document_in_sync = self.document().is_none_or(|document| {
            document.baseline_identity_matches(
                host_root,
                pitch_key.as_deref(),
                layout_key.as_deref(),
                dyn_key.as_deref(),
            )
        });
        if before == after && document_in_sync {
            return;
        }
        // Publish "analysis original line + layout key", not the display array; the layout key
        // comes only from the assembler (`params.pitch_layout_key`, carried by `from_params`),
        // never computed from the current timeline.
        let snapshot = {
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            timeline.params_by_root_track.get(&root).cloned()
        };
        if let (Some(params), Some(document)) = (snapshot, self.document()) {
            if params.pitch_orig_key.is_some() || params.dyn_orig_key.is_some() {
                document.publish_baseline(
                    host_root,
                    hifishifter_kernel::editor::param_authority::RootBaseline::from_params(&params),
                );
            }
        }
    }

    pub(super) fn note_authority_step(&self) {
        let Some(document) = self.document() else {
            return;
        };
        let Some(post) = document.snapshot_edit_state() else {
            return;
        };
        // Host mode: TimelineHistory does not take part; only ParamHistory is updated.
        let position = if self.host_history_enabled() {
            None
        } else {
            Some(self.history.lock_or_recover().position)
        };
        let mut history = document.param_history.lock_or_recover();
        history.note_write(post.clone());
        if let Some(position) = position {
            history.set_local_snapshot(position, post);
        }
    }
}
/// Reference curves to push this round: (curve, geometry fingerprint, push sequence).
type ClipPitchPayload = (hifishifter_kernel::pitch_clip::ClipPitchCurve, u64, u64);

/// Plan one `clip_pitch_data` push. Pure so it can be asserted without a real session. A cache
/// miss does not count as sent: `next` is only advanced for curves actually built, so the next
/// event retries.
fn plan_clip_pitch_emit<F>(
    timeline: &hifishifter_kernel::state::TimelineState,
    previous: &HashMap<String, crate::editor::session::EmittedClipPitch>,
    frame_period_ms: f64,
    next_seq: &mut u64,
    mut build: F,
) -> (
    Vec<ClipPitchPayload>,
    HashMap<String, crate::editor::session::EmittedClipPitch>,
    usize,
)
where
    F: FnMut(
        &hifishifter_kernel::state::Clip,
    ) -> Option<hifishifter_kernel::pitch_clip::ClipPitchCurve>,
{
    let mut payloads = Vec::new();
    let mut next = HashMap::with_capacity(timeline.clips.len());
    let mut misses = 0usize;
    for clip in &timeline.clips {
        let key = hifishifter_kernel::pitch_clip::clip_pitch_emit_key(clip);
        if let Some(entry) = previous.get(&clip.id).copied() {
            if entry.key == key {
                // Unchanged: do not send, but keep the identity.
                next.insert(clip.id.clone(), entry);
                continue;
            }
        }
        match build(clip) {
            Some(curve) => {
                let seq = {
                    *next_seq += 1;
                    *next_seq
                };
                next.insert(
                    clip.id.clone(),
                    crate::editor::session::EmittedClipPitch {
                        key,
                        seq,
                        source_window: curve.source_window_sec,
                    },
                );
                payloads.push((curve, key, seq));
            }
            None => {
                // Cache miss is not "sent": leave `next` untouched, retry next round.
                misses += 1;
            }
        }
    }
    let _ = frame_period_ms;
    (payloads, next, misses)
}

#[cfg(test)]
mod clip_pitch_emit_tests;
