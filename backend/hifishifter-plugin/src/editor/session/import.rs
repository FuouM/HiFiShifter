//! Load / import-domain commands of `EditorSession`: document assembly (`ensure_loaded`),
//! capture timeline loading, source path materialization, ID rewriting, host fact projection,
//! import-ready announcements.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/session/import.md

use super::*;
use hifishifter_plugin_core::sync;

/// Budget (ms) for "waiting for one assembly" (3 s covers a normal deferred assembly).
pub(crate) const ASSEMBLY_PENDING_BUDGET_MS: u64 = 3_000;

/// Wall-clock milliseconds, only for "how long did we wait" readings (a clock jump can at worst
/// end one wait early or late; a process-monotonic clock would read 0 right after start).
pub(crate) fn session_now_ms() -> u64 {
    hifishifter_host_link::now_ms()
}

impl EditorSession {
    /// Install the document's (host id space) root params into this session's (UI id space)
    /// timeline. Must map, not replace: document keys are `track`, ours `{namespace}track`
    /// (see `rewrite_ids`).
    pub(super) fn install_document_params(
        &self,
        timeline: &mut TimelineState,
        params: &std::collections::BTreeMap<String, TrackParamsState>,
    ) {
        let live = timeline
            .tracks
            .iter()
            .map(|track| track.id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        // Lock order: timeline -> pitch_assembly_pending (the latter never takes timeline back,
        // and is never held across host calls).
        let mut pending = self.pitch_assembly_pending.lock_or_recover();
        // Patch per root, not replace the table: the composed view only has roots computable
        // this round, and replacing would delete absent roots (their parameter line vanishes).
        for (root, entry) in params.iter() {
            let namespaced = format!("{}{root}", self.namespace);
            let key = if live.contains(&namespaced) {
                namespaced
            } else {
                root.clone()
            };
            if live.contains(&key) {
                // I6: the key must equal the one computed on **this projection**. Keys are a
                // function of the projection, not of the curve; two projections writing one slot
                // in turn caused an INVALIDATE / re-assembly loop. Equal: keep; unequal: drop and
                // log one line. Never blindly clear (the render gate would stay closed) and never
                // blindly write (an unassembled all-zero line would be called "assembled").
                let mut entry = entry.clone();
                let local_content =
                    hifishifter_kernel::pitch_analysis::build_root_pitch_key(timeline, &key);
                // No local layout key: the only source of the layout key is the assembler.
                match entry.pitch_orig_key.as_deref() {
                    // Never assembled: keep "none".
                    None => {
                        pending.remove(&key);
                        entry.pitch_orig_pending_since_ms = None;
                    }
                    Some(document_key) if document_key == local_content => {
                        // Same content does not mean same layout: change nothing here, the
                        // assembler writes the layout key and re-assembles on mismatch.
                        pending.remove(&key);
                        entry.pitch_orig_pending_since_ms = None;
                    }
                    Some(document_key) => {
                        let clips = hifishifter_kernel::pitch_analysis::pitch_source_projection(
                            timeline, &key,
                        )
                        .count();
                        // Two mismatches must be told apart (see
                        // `TrackParamsState::pitch_projection_fingerprint`): same projection with
                        // different content/geometry needs re-assembly (drop the key); different
                        // clip sets make this round's keys incomparable. No fingerprint (old
                        // payload) is treated as "same projection".
                        let local_fingerprint =
                            hifishifter_kernel::pitch_analysis::projection_fingerprint(
                                timeline, &key,
                            );
                        let same_projection =
                            entry
                                .pitch_projection_fingerprint
                                .is_none_or(|document_fingerprint| {
                                    document_fingerprint == local_fingerprint
                                });
                        if same_projection {
                            // Same projection, different content key: record "waiting for an
                            // assembly" in `pitch_orig_pending_since_ms` but keep the key (a stale
                            // line is visible and renderable).
                            let started =
                                *pending.entry(key.clone()).or_insert_with(session_now_ms);
                            let waited = session_now_ms().saturating_sub(started);
                            if waited >= ASSEMBLY_PENDING_BUDGET_MS {
                                pending.remove(&key);
                                entry.pitch_orig_pending_since_ms = None;
                                hifishifter_kernel::log_limiter::emit_limited_key(
                                    log::Level::Warn,
                                    "ara.projection.pending-budget",
                                    format_args!(
                                        "[ara] the original-pitch assembly for root_track={key} has been \
                                         pending for {waited} ms (budget {ASSEMBLY_PENDING_BUDGET_MS} ms); the \
                                         previous key is kept so the reference line stays visible instead of \
                                         turning grey forever"
                                    ),
                                );
                            } else {
                                entry.pitch_orig_pending_since_ms = Some(started);
                                hifishifter_kernel::log_limiter::emit_limited_key(
                                    log::Level::Warn,
                                    "ara.projection.key-mismatch",
                                    format_args!(
                                        "[ara] the document and this projection disagree on the original-pitch \
                                         key for root_track={key} (clips={clips}, pending {waited} ms); the previous \
                                         key is kept so the reference line stays visible and renderable, and the \
                                         next assembly round replaces it (document={document_key:.12}… \
                                         local={local_content:.12}…)"
                                    ),
                                );
                                // Do not drop the key (see `RootBaseline` / I6): `None` only means
                                // "no original line data at all". Re-assembly is not skipped:
                                // `build_pitch_job` compares the freshly computed content key.
                            }
                        } else {
                            // Projections diverged: write no key (see `pitch_ledger`); keep the
                            // document-side key and curve and only log one line.
                            pending.remove(&key);
                            entry.pitch_orig_pending_since_ms = None;
                            hifishifter_kernel::log_limiter::emit_limited_key(
                                log::Level::Warn,
                                "ara.projection.diverged",
                                format_args!(
                                    "[ara] the document and this projection cover different clips for \
                                     root_track={key} (local clips={clips}); the document key is kept \
                                     unchanged — a divergence is \"not aligned yet\", not \"needs a rebuild\", \
                                     and no key may be written without the curve it belongs to"
                                ),
                            );
                        }
                    }
                }
                timeline.params_by_root_track.insert(key, entry);
            }
        }
    }

    pub(in crate::editor) fn source_files_pending(&self) -> bool {
        self.source_files.pending()
    }

    pub(crate) fn ensure_loaded(&self, force: bool) -> Result<(), String> {
        let _startup_span =
            crate::startup::Span::new("editor.load", self.document().map_or(0, |d| d.id), 0);
        if self.is_capture() {
            return self.load_capture_timeline(force);
        }
        let document = self.require_document()?;
        // The GUI inventory has its own generation: paste/delete may precede the ARA model
        // callback and must not be swallowed by the model cache's early return.
        if self.loaded.lock_or_recover().initialized
            && document.renderer_owners().is_empty()
            && !self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clips
                .is_empty()
        {
            return Err("Conflict: no active renderer; local curves preserved".into());
        }
        if self.loaded.lock_or_recover().initialized {
            self.refresh_ui_geometry(&document, false);
        }
        let versions = document.editor_versions()?;
        {
            let mut loaded = self.loaded.lock_or_recover();
            let audio_current =
                loaded.audio == document.editor_audio_revision.load(Ordering::Acquire);
            if loaded.initialized
                && (loaded.edit, loaded.model, loaded.scope) == versions
                && audio_current
                && !force
            {
                return Ok(());
            }
            if loaded.initialized
                && loaded.model == versions.1
                && loaded.scope == versions.2
                && audio_current
                && !force
                && loaded.view.as_ref().is_some_and(|view| {
                    document
                        .workspace_projection()
                        .is_ok_and(|now| now == view.projection)
                })
            {
                loaded.edit = versions.0;
                return Ok(());
            }
        }
        // An unapplied generation is not a host conflict (`workspace_snapshot` overlays local
        // curves on the latest geometry); reload is only deferred while ARA has not re-delivered
        // input. "Not ready within a session" is a convergent deferral (waiting for
        // `endEditing`), not a conflict; only "not in a session and no input" is a real one.
        // Never loaded yet: continue, or the UI stays blank.
        if !force && !document.model_settled.load(Ordering::Acquire) {
            if document.editing_session.load(Ordering::Acquire) {
                if self.loaded.lock_or_recover().initialized {
                    return Ok(());
                }
            } else if !document.workspace_timeline()?.clips.is_empty() {
                // Not always a Conflict: the host may send neither `endEditing` nor
                // `notifyModelUpdates` (background restore, mid project load). If we observed the
                // content change (`last_content_change`), refresh from the last published
                // timeline. T2: ask where the input is stuck first: `AwaitingSamples` /
                // `AwaitingRegions` are not conflicts (wait a tick), `Degraded` is a real,
                // actionable fault classified by `host_audio`; only "no reading and no
                // observation" keeps the Conflict semantics.
                let verdict = document.input_verdict();
                let known_cause = matches!(
                    verdict,
                    Some(
                        crate::render::document::InputVerdict::AwaitingSamples
                            | crate::render::document::InputVerdict::AwaitingRegions
                            | crate::render::document::InputVerdict::Degraded
                    )
                );
                let observed_change = document.last_content_change.lock_or_recover().is_some();
                if !observed_change && !known_cause {
                    return Err(
                        "Conflict: host changed; local curves preserved, host is not ready".into(),
                    );
                }
                let stale = document
                    .last_content_change
                    .lock_or_recover()
                    .is_none_or(|at| at.elapsed() >= crate::render::document::EDIT_SETTLE_GRACE);
                if stale {
                    static STALE_EDIT_SESSIONS: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    let total =
                        STALE_EDIT_SESSIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    let waited_ms = document
                        .last_content_change
                        .lock_or_recover()
                        .map_or(0, |at| at.elapsed().as_millis());
                    hifishifter_kernel::log_limiter::emit_limited_key(
                        log::Level::Warn,
                        "ara.ready.stale",
                        format_args!(
                            "[ara] the host changed the model but never closed the edit \
                             session; publishing the last timeline until it does \
                             (waited_ms={waited_ms} total={total})"
                        ),
                    );
                }
            }
        }
        let (snapshot, scope, view) = document.workspace_snapshot()?;
        let mut timeline = snapshot.timeline;
        // The snapshot freezes the take authority; rebuild the flat projection first, then
        // judge the real reverse / combined rate.
        for clip in &mut timeline.clips {
            clip.normalize_takes();
        }
        // Forward rates go to the kernel pitch-keeping path. Reversal is existing **host** state
        // (REAPER `SOURCE SECTION MODE` / negative `PLAYRATE`), not a user error: it is
        // materialized as usual (`ReversePolicy::Materialize`). ARA reports **mirrored
        // coordinates** (F-4); the seeding layer (`project_host_take_facts_locked`) flips the
        // window back forward and the kernel reverse math takes the window backwards.
        if timeline.target_param_frames(timeline.frame_period_ms()) > 1_000_000 {
            return Err("ARA editor parameter frame budget exceeded for project span".into());
        }
        let views: Vec<_> = snapshot
            .sources
            .iter()
            .map(|(id, pcm)| PcmView {
                persistent_id: id,
                sample_rate: pcm.sample_rate,
                planes: &pcm.planes,
            })
            .collect();
        // The content hash decides the private analysis path; generations and project position
        // must not create a new F0 cache identity.
        let dir = self.pcm_dir.join("sources");
        let bytes: usize = snapshot
            .sources
            .iter()
            .map(|(_, pcm)| pcm.planes.iter().map(|p| p.len() * 4).sum::<usize>())
            .sum();
        let prepared = if !force && bytes > 64 * 1024 {
            let wake = self.queue.clone();
            match self.source_files.prepare(
                &snapshot.sources,
                &dir,
                hifishifter_plugin_core::budget::global_budget().limit(),
                move || {
                    let _ = wake.try_send(Job::Wake);
                },
            )? {
                Some(paths) => Some(paths),
                None => {
                    if !self.loaded.lock_or_recover().initialized {
                        let mut metadata = timeline;
                        self.rewrite_ids(&mut metadata, true);
                        document.present_host_inventory(&mut metadata, &self.namespace);
                        self.publish_host_tracks();
                        self.project_host_facts(&mut metadata);
                        for clip in &mut metadata.clips {
                            clip.set_source_path(None);
                            for take in &mut clip.takes {
                                take.source_path = None;
                            }
                        }
                        metadata.selected_track_id = metadata
                            .selected_track_id
                            .or_else(|| metadata.tracks.first().map(|t| t.id.clone()));
                        self.restore_plugin_clip_state(
                            &document.edits.lock_or_recover_ranked(sync::LockRank::Edits),
                            &mut metadata,
                        );
                        {
                            let mut loaded = self.loaded.lock_or_recover();
                            loaded.metadata_loaded = true;
                            loaded.edit = snapshot.revision;
                            loaded.model = snapshot.model_revision;
                            loaded.scope = scope;
                            loaded.audio = snapshot.audio_revision;
                            loaded.view = Some(view.clone());
                        }
                        self.clip_count
                            .store(metadata.clips.len() as u64, Ordering::Release);
                        *self
                            .timeline
                            .lock_or_recover_ranked(sync::LockRank::Timeline) = metadata;
                        for owner in document.renderer_owners() {
                            owner.startup_stage(crate::startup::Stage::Metadata);
                        }
                        self.notify_timeline();
                    }
                    return Err("source files are preparing".into());
                }
            }
        } else {
            None
        };
        let (mut timeline, reverse_paths) = if let Some(paths) = prepared {
            hifishifter_kernel::editor::host_pcm::materialize_prepared(
                timeline,
                &views,
                &dir,
                hifishifter_plugin_core::budget::global_budget().limit(),
                hifishifter_kernel::editor::host_pcm::ReversePolicy::Materialize,
                &paths,
            )?
        } else {
            materialize_with_byte_limit(
                timeline,
                &views,
                &dir,
                hifishifter_plugin_core::budget::global_budget().limit(),
                hifishifter_kernel::editor::host_pcm::ReversePolicy::Materialize,
            )?
        };
        // Stale state or a same-URI audio swap must not falsely report ready (the actor
        // re-assembles from a complete clip cache). Revoke "gave up waiting" here: this is the
        // only semantic point for re-analysis on new material (see `analysis_abandoned`).
        self.analysis_abandoned.lock_or_recover().clear();
        // T1: `pitch_orig_key` is not cleared here; invalidation belongs to the baseline layer
        // (`RootBaseline::pitch_key` shares its source with `build_root_pitch_key`). Same-source
        // PCM swap invalidation is not wired yet (Plan 9.2).
        self.rewrite_ids(&mut timeline, true);
        self.retain_display_waveforms(&mut timeline, false);
        document.present_host_inventory(&mut timeline, &self.namespace);
        self.publish_host_tracks();
        document.present_private_groups(&mut timeline, &self.namespace);
        // Must be paired: the inventory holds host mirrored coordinates, this flips reversed
        // windows back (see `project_host_facts`).
        self.project_host_facts(&mut timeline);
        Self::restore_materialized_source_paths(&mut timeline, &reverse_paths);
        self.retain_display_waveforms(&mut timeline, true);
        self.restore_plugin_clip_state(
            &document.edits.lock_or_recover_ranked(sync::LockRank::Edits),
            &mut timeline,
        );
        // Late audio only completes resources; it must not move the selection to the first clip.
        {
            let previous = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            if previous
                .selected_track_id
                .as_ref()
                .is_some_and(|id| timeline.tracks.iter().any(|track| &track.id == id))
            {
                timeline.selected_track_id = previous.selected_track_id.clone();
            }
            if previous
                .selected_clip_id
                .as_ref()
                .is_some_and(|id| timeline.clips.iter().any(|clip| &clip.id == id))
            {
                timeline.selected_clip_id = previous.selected_clip_id.clone();
            }
        }
        if timeline.selected_track_id.is_none() {
            timeline.selected_track_id = timeline.tracks.first().map(|t| t.id.clone());
        }
        if timeline.selected_clip_id.is_none() {
            timeline.selected_clip_id = timeline.clips.first().map(|c| c.id.clone());
        }
        self.apply_host_selection(&mut timeline);
        self.publish_duration(timeline.project_sec);
        self.publish_ui_index(&timeline);
        self.clip_count
            .store(timeline.clips.len() as u64, Ordering::Release);
        for owner in document.renderer_owners() {
            owner.startup_stage(crate::startup::Stage::Metadata);
        }
        *self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline) = timeline;
        {
            let loaded = self.loaded.lock_or_recover();
            if force
                || (!loaded.initialized && !loaded.metadata_loaded)
                || loaded.model != snapshot.model_revision
                || loaded.scope != scope
            {
                *self.history.lock_or_recover() = Default::default();
            }
        }
        *self.loaded.lock_or_recover() = Loaded {
            initialized: true,
            metadata_loaded: true,
            edit: snapshot.revision,
            model: snapshot.model_revision,
            scope,
            audio: snapshot.audio_revision,
            reverse_paths,
            view: Some(view),
        };
        *self.error.lock_or_recover() = None;
        self.clear_render_error();
        // Do not declare "audio applied" here: `applied` means this generation's **audio** was
        // published; the writer is the render completion branch (`complete_render`).
        self.peaks.lock_or_recover().clear();
        // The UI cache may update again after the snapshot returns: force the next round to sync
        // by the short-transaction version so the change is not swallowed.
        self.ui_geometry_version.store(0, Ordering::Release);
        self.ui_presentation_version.store(0, Ordering::Release);
        self.complete_cached_analysis();
        self.schedule_analysis();
        // Push curves on any geometry/content change (`emit_clip_pitch_data_if_changed`).
        self.emit_clip_pitch_data_if_changed();
        // Only request synthesis / notify when the GUI would see a difference (see
        // `notified_fingerprint`), or a version-only reload loops with the frontend re-fetch.
        if self.notify_timeline() {
            self.render_requested.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Capture-form load: geometry comes from the capture store, edited curves of this session
    /// are kept (keyed by the take-stable `capture-track` identity). Geometry is rebuilt every
    /// time because the store has a single version quantity; `materialize` is content-addressed.
    fn load_capture_timeline(&self, force: bool) -> Result<(), String> {
        let owner = self.capture_owner().ok_or("capture host is gone")?;
        // Version = material generation, not take number: deleting an earlier take changes the
        // timeline too.
        let version = owner.capture().revision();
        {
            let loaded = self.loaded.lock_or_recover();
            if loaded.initialized && !force && loaded.model == version {
                return Ok(());
            }
        }
        let (timeline, sources) = owner.capture().session_timeline();
        // The restore payload merges into `kept` so it goes through the same normalization
        // (`ensure_params_for_root`); current user edits win over the archive.
        let mut restored = self.pending_capture_edits.lock_or_recover().take();
        // Bind the namespace here: payload keys are stable, `rewrite_ids` below rewrites the
        // projection into the current namespace; otherwise `kept.get(root)` always misses.
        if let Some(edits) = restored.as_mut() {
            edits.bind_to_namespace(&self.namespace);
        }
        let mut kept: HashMap<String, TrackParamsState> = restored
            .as_ref()
            .map(|edits| {
                edits
                    .params_by_root_track
                    .iter()
                    .map(|(root, params)| (root.clone(), params.clone()))
                    .collect()
            })
            .unwrap_or_default();
        kept.extend(
            self.timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .params_by_root_track
                .iter()
                .map(|(root, params)| (root.clone(), params.clone())),
        );
        let views: Vec<PcmView<'_>> = sources
            .iter()
            .map(|(id, pcm)| PcmView {
                persistent_id: id,
                sample_rate: pcm.sample_rate,
                planes: &pcm.planes,
            })
            .collect();
        let dir = self.pcm_dir.join("sources");
        let (mut timeline, reverse_paths) = materialize_with_byte_limit(
            timeline,
            &views,
            &dir,
            hifishifter_plugin_core::budget::global_budget().limit(),
            hifishifter_kernel::editor::host_pcm::ReversePolicy::Materialize,
        )?;
        // Namespace first, then match curves by key (kept keys are already namespaced).
        self.rewrite_ids(&mut timeline, true);
        // Non-ARA: host MIDI is part of the timeline. A workspace refresh failure only logs
        // (Capture audio stays usable).
        if let Err(error) = self.refresh_host_midi_workspace(&owner) {
            log::debug!("[midi] host MIDI workspace unavailable: {error}");
        } else {
            self.host_midi.with_workspace(|workspace| {
                crate::editor::workspace::present_host_midi(
                    &mut timeline,
                    workspace,
                    &self.namespace,
                );
            });
        }
        // Content identity follows the PCM: the content-hash fingerprint guarantees "same take
        // number, different content" misses and "same content, other take" hits. ARA fingerprints
        // come from `refresh_source_fingerprints`; this serves Capture only.
        let fingerprints = owner.capture().content_fingerprints();
        for clip in &mut timeline.clips {
            let Some(content_id) = clip.content_id().clone() else {
                continue;
            };
            let Some(stamp) = fingerprints.get(&content_id).copied() else {
                continue;
            };
            clip.set_source_file_fingerprint(Some(stamp));
            // The generation goes to the registry, not the clip (`pitch_analysis::cache::content_generation`).
            for token in [format!("capture://{content_id}"), content_id.clone()] {
                hifishifter_kernel::pitch_analysis::cache::note_content_generation(&token, stamp);
            }
            let identity = clip.content_identity().clone().unwrap_or_else(|| {
                hifishifter_kernel::state::ClipContentIdentity::from_published_token(&content_id)
            });
            clip.set_content_identity(identity);
        }
        let roots = timeline
            .clips
            .iter()
            .filter_map(|clip| timeline.resolve_root_track_id(&clip.track_id))
            .collect::<std::collections::BTreeSet<_>>();
        // Only curves of roots still on the timeline are carried over.
        timeline.params_by_root_track = roots
            .iter()
            .filter_map(|root| kept.get(root).map(|params| (root.clone(), params.clone())))
            .collect();
        // Always run: normalizes curves to the project frame count and drops mismatched
        // original-line caches (user edits are kept).
        for root in roots {
            timeline.ensure_params_for_root(&root);
        }
        // Curves were normalized with `kept`; other user content (scale / tempo map / private
        // groups / track settings) is overlaid once here (no source in the projection).
        if let Some(edits) = restored.as_ref() {
            crate::editor::capture_edits::apply_project_state(&mut timeline, edits);
        }
        // Invalidation authority is the expected-key comparison in `ensure_params_for_root`
        // (matching roots keep their key); do not clear again here, or every forced reload
        // (VEGAS calls setState -> request_reload on every setActive) would make a bumped
        // version and re-render identically. Revoking "gave up waiting" stays: new material gets
        // another chance.
        self.analysis_abandoned.lock_or_recover().clear();
        // Host musical readings are read-only host authority; Capture has no document and reads
        // the owner's own clock.
        if let Some(clock) = owner.clock.get() {
            if let Some(tempo) = clock.tempo() {
                if tempo.is_finite() && tempo > 0.0 {
                    timeline.bpm = tempo;
                }
            }
            if let Some((numerator, denominator)) = clock.time_signature() {
                let mut project = self.project.lock_or_recover();
                project.beats_per_bar = (numerator as u32).clamp(1, 32);
                project.time_signature_denominator = (denominator as u32).clamp(1, 32);
            }
        }
        {
            let previous = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            if previous
                .selected_track_id
                .as_ref()
                .is_some_and(|id| timeline.tracks.iter().any(|track| &track.id == id))
            {
                timeline.selected_track_id = previous.selected_track_id.clone();
            }
            if previous
                .selected_clip_id
                .as_ref()
                .is_some_and(|id| timeline.clips.iter().any(|clip| &clip.id == id))
            {
                timeline.selected_clip_id = previous.selected_clip_id.clone();
            }
            // Carry the track's own settings over: they are user choices (not geometry) and
            // the projection rebuilds tracks every time. First creation still gets the
            // projection defaults (`capture/timeline.rs`).
            for track in &mut timeline.tracks {
                let Some(old) = previous.tracks.iter().find(|t| t.id == track.id) else {
                    continue;
                };
                track.compose_enabled = old.compose_enabled;
                track.pitch_analysis_algo = old.pitch_analysis_algo.clone();
                track.volume = old.volume;
                track.muted = old.muted;
                track.solo = old.solo;
            }
            // Rebuilt Takes keep only source/window-current analysis.
            let frame_period_ms = timeline.frame_period_ms();
            for clip in &mut timeline.clips {
                let window = clip_audible_window(clip);
                let clip_source = clip.source_path().clone();
                for take in &mut clip.takes {
                    let source = take
                        .source_path
                        .as_deref()
                        .or(clip_source.as_deref())
                        .unwrap_or_default();
                    let digest = syllable_source_digest(source, take, frame_period_ms);
                    let cached = take.syllable_analysis.as_ref().or_else(|| {
                        previous
                            .clips
                            .iter()
                            .find(|old| old.id == clip.id)
                            .and_then(|old| old.takes.iter().find(|old| old.id == take.id))
                            .and_then(|old| old.syllable_analysis.as_ref())
                    });
                    take.syllable_analysis = cached
                        .filter(|a| a.is_current_for_window(&digest, window))
                        .cloned();
                }
            }
        }
        if timeline.selected_track_id.is_none() {
            timeline.selected_track_id = timeline.tracks.first().map(|t| t.id.clone());
        }
        if timeline.selected_clip_id.is_none() {
            timeline.selected_clip_id = timeline.clips.first().map(|c| c.id.clone());
        }
        self.publish_duration(timeline.project_sec);
        self.clip_count
            .store(timeline.clips.len() as u64, Ordering::Release);
        *self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline) = timeline;
        *self.loaded.lock_or_recover() = Loaded {
            initialized: true,
            metadata_loaded: true,
            edit: 0,
            model: version,
            scope: version,
            audio: version,
            reverse_paths,
            // Capture has no host atlas, hence no edit baseline (commits skip the accept gate).
            view: None,
        };
        *self.error.lock_or_recover() = None;
        self.clear_render_error();
        self.peaks.lock_or_recover().clear();
        self.complete_cached_analysis();
        self.schedule_analysis();
        // Push curves on any geometry/content change (`emit_clip_pitch_data_if_changed`).
        self.emit_clip_pitch_data_if_changed();
        self.render_requested.store(true, Ordering::Release);
        self.host_version.fetch_add(1, Ordering::AcqRel);
        self.emit(
            "plugin_host_changed",
            json!({"version":self.host_version.load(Ordering::Acquire)}),
        );
        Ok(())
    }

    /// The waveform entry only accepts paths generated from host PCM by this session (JS must
    /// not read arbitrary local files). Three answers: not-yet-authorized (transient, empty
    /// payload = not ready, the frontend has a 3 s cooldown and bounded retry), denied (a
    /// security boundary) and ready.
    pub(in crate::editor) fn check_source(&self, path: &str) -> SourceCheck {
        if self
            .loaded
            .lock_or_recover()
            .reverse_paths
            .contains_key(path)
            || self
                .display_waveforms
                .lock_or_recover()
                .values()
                .any(|(_, clip, _)| clip.source_path().as_deref() == Some(path))
        {
            return SourceCheck::Ready;
        }
        // Not a relaxation of the boundary: only paths we just wrote for a host item, recorded
        // after the host item exists (evidence from the host, not the caller).
        if self
            .document()
            .is_some_and(|document| document.pending_import_for_source(path))
        {
            // Plain info, no rate limit: `check-log-levels.py` forbids limiting Info narrative.
            log::info!("[waveform] not-yet-authorized path={path} (a pending import owns it)");
            return SourceCheck::NotYetAuthorized;
        }
        SourceCheck::Denied
    }

    /// Inventory uses document source IDs; analysis may only use the PCM files
    /// already materialized from authorized samples. Map identities back after
    /// every inventory projection, without opening any host media path.
    pub(super) fn restore_materialized_source_paths(
        timeline: &mut TimelineState,
        reverse_paths: &HashMap<String, String>,
    ) {
        let paths: HashMap<&str, &str> = reverse_paths
            .iter()
            .map(|(path, source)| (source.as_str(), path.as_str()))
            .collect();
        let restore = |source: &mut Option<String>| {
            if let Some(path) = source.as_deref().and_then(|id| paths.get(id)) {
                *source = Some((*path).to_owned());
            }
        };
        for clip in &mut timeline.clips {
            let mut clip_path = clip.source_path().clone();
            restore(&mut clip_path);
            clip.set_source_path(clip_path);
            for take in &mut clip.takes {
                restore(&mut take.source_path);
            }
        }
    }

    fn rewrite_ids(&self, timeline: &mut TimelineState, to_ui: bool) {
        let id = |value: &str| {
            if to_ui {
                format!("{}{value}", self.namespace)
            } else {
                value
                    .strip_prefix(&self.namespace)
                    .unwrap_or(value)
                    .to_owned()
            }
        };
        for track in &mut timeline.tracks {
            track.id = id(&track.id);
            track.parent_id = track.parent_id.as_deref().map(id);
        }
        for clip in &mut timeline.clips {
            clip.id = id(&clip.id);
            clip.track_id = id(&clip.track_id);
        }
        timeline.selected_track_id = timeline.selected_track_id.as_deref().map(id);
        timeline.selected_clip_id = timeline.selected_clip_id.as_deref().map(id);
        timeline.params_by_root_track = std::mem::take(&mut timeline.params_by_root_track)
            .into_iter()
            .map(|(key, value)| (id(&key), value))
            .collect();
    }

    /// Project **host facts** (direction / loop source / channel mode / forward source window)
    /// onto the editor timeline. Must follow `present_host_inventory`: that writes the raw
    /// `D_STARTOFFS` (mirrored coordinates when reversed) and `project_host_take_facts_locked`
    /// is the only mirror-restoration point; callers invoke the two explicitly as a pair.
    fn project_host_facts(&self, timeline: &mut TimelineState) {
        if let Some(document) = self.document() {
            document.project_host_take_facts_locked(timeline);
        }
    }

    /// Map authorized private analysis paths back to ARA identity; unknown paths fail.
    pub(super) fn native_timeline(
        &self,
        mut timeline: TimelineState,
    ) -> Result<TimelineState, String> {
        self.rewrite_ids(&mut timeline, false);
        if let Some(document) = self.document() {
            if !document.ui_tracks_snapshot().is_empty() {
                // GUI placeholders, names / ordering and visible duration never enter the audio
                // authority; only editable parameter / track values.
                let mut host = document.workspace_timeline()?;
                if !document
                    .edits
                    .lock_or_recover_ranked(sync::LockRank::Edits)
                    .groups
                    .is_empty()
                {
                    let ids = host
                        .tracks
                        .iter()
                        .map(|track| track.id.clone())
                        .collect::<std::collections::BTreeSet<_>>();
                    let (mut flat, grouped) = document
                        .private_parameter_views(timeline.selected_clip_id.clone(), None)?;
                    crate::editor::private_groups::expand_parameter_changes(
                        &timeline, &grouped, &mut flat,
                    )?;
                    flat.tracks.retain(|track| ids.contains(&track.id));
                    flat.params_by_root_track.retain(|id, _| ids.contains(id));
                    flat.selected_track_id =
                        timeline.selected_track_id.filter(|id| ids.contains(id));
                    return Ok(flat);
                }
                for track in &mut host.tracks {
                    if let Some(client) = timeline.tracks.iter().find(|t| t.id == track.id) {
                        track.volume = client.volume;
                        track.muted = client.muted;
                        track.solo = client.solo;
                        track.compose_enabled = client.compose_enabled;
                        track.pitch_analysis_algo = client.pitch_analysis_algo.clone();
                    }
                }
                host.params_by_root_track = timeline
                    .params_by_root_track
                    .into_iter()
                    .filter(|(id, _)| host.tracks.iter().any(|t| &t.id == id))
                    .collect();
                host.selected_track_id = timeline
                    .selected_track_id
                    .filter(|id| host.tracks.iter().any(|t| &t.id == id));
                host.selected_clip_id = timeline
                    .selected_clip_id
                    .filter(|id| host.clips.iter().any(|clip| &clip.id == id));
                return Ok(host);
            }
        }
        // Host display placeholders have no ARA audio authorization: commit only the real active
        // graph, never feed placeholders to analysis / synthesis.
        if let Some(document) = self.document() {
            let ids = document.clip_ids.lock_or_recover();
            timeline
                .clips
                .retain(|clip| ids.values().any(|id| id == &clip.id));
            drop(ids);
            let host = document
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            if let Some(host) = host.as_ref() {
                timeline
                    .tracks
                    .retain(|t| host.tracks.iter().any(|h| h.id == t.id));
                timeline
                    .params_by_root_track
                    .retain(|id, _| host.tracks.iter().any(|t| &t.id == id));
            }
        }
        let loaded = self.loaded.lock_or_recover();
        for clip in &mut timeline.clips {
            // Ordinary host fades are decoration only; restore to the ARA kernel domain to avoid
            // fading twice.
            clip.fade_in_sec = 0.;
            clip.fade_out_sec = 0.;
            clip.auto_fade_in_sec = 0.;
            clip.auto_fade_out_sec = 0.;
            clip.fade_in_shape = 0.;
            clip.fade_out_shape = 0.;
            clip.fade_in_dir = 0.;
            clip.fade_out_dir = 0.;
            // The host applies item / take / track gain; restore all three to dry before commit
            // so ARA synthesis does not multiply the same knob again.
            clip.set_gain(1.);
            clip.clip_gain = 1.;
            for take in &mut clip.takes {
                take.gain = 1.;
            }
            let mut clip_path = clip.source_path().clone();
            for path in std::iter::once(&mut clip_path)
                .chain(clip.takes.iter_mut().map(|t| &mut t.source_path))
            {
                let local = path.as_ref().ok_or("clip analysis source missing")?;
                *path = Some(
                    loaded
                        .reverse_paths
                        .get(local)
                        .ok_or("unknown analysis path")?
                        .clone(),
                );
            }
            clip.set_source_path(clip_path);
            clip.normalize_takes();
        }
        Ok(timeline)
    }

    /// After selecting a region, take a read-only projection from the live doc so overlapping
    /// areas do not show the previous material's curve.
    pub(in crate::editor) fn select_source_projection(&self) -> Result<(), String> {
        if self
            .error
            .lock_or_recover()
            .as_ref()
            .is_some_and(|error| error.starts_with("Conflict"))
        {
            return Ok(());
        }
        // Capture: no host region parameters to project; the timeline curves are the authority.
        let Some(document) = self.document() else {
            return Ok(());
        };
        let current = self.native_timeline(
            self.timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clone(),
        )?;
        let roots = document.selected_source_parameters(&current)?;
        let mut timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        timeline.params_by_root_track.extend(
            roots
                .into_iter()
                .map(|(root, params)| (format!("{}{root}", self.namespace), params)),
        );
        Ok(())
    }

    /// Fingerprint of "what the GUI would see this round": timeline content + two host fact
    /// generations (the payload also has decorations derived from them: `host_media`,
    /// `host_fades`).
    pub(super) fn published_fingerprint(&self) -> u64 {
        let mut fingerprint = hifishifter_kernel::state::timeline_fingerprint(
            &self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline),
        );
        if let Some(document) = self.document() {
            fingerprint ^= document
                .ui_geometry_revision
                .load(Ordering::Acquire)
                .rotate_left(17);
            fingerprint ^= document
                .editor_audio_revision
                .load(Ordering::Acquire)
                .rotate_left(33);
        }
        fingerprint
    }

    /// Emit "pending import became real" as its own event: `plugin_host_changed` cannot tell
    /// the frontend that the host finally claimed the import (clear pending, normalize, swap the
    /// hatched placeholder for a real clip).
    pub(crate) fn announce_import_ready(
        &self,
        resolved: &[crate::render::document::ResolvedImport],
    ) {
        for entry in resolved {
            self.emit(
                "import_ready",
                json!({
                    "item": entry.item,
                    "clipId": format!("{}{}", self.namespace, entry.clip_id),
                    // `trackId` is only a diagnostic hint (the host may have moved it); the
                    // frontend locates by clipId.
                    "trackId": entry
                        .landed_track
                        .as_ref()
                        .map(|id| format!("{}{}", self.namespace, id)),
                    "pending": false,
                    "rounds": entry.rounds,
                    "afterMs": entry.elapsed.as_millis() as u64,
                }),
            );
        }
    }

    /// Report imports that waited too long to be claimed (20 ms view timer; once per import).
    /// The timer asks, not the publish path: if the host never publishes, that path never runs.
    pub(crate) fn report_stalled_imports(&self) {
        let Some(document) = self.document() else {
            return;
        };
        for (item, elapsed) in document.take_stalled_imports(IMPORT_STALL_AFTER) {
            log::warn!(
                "[import] stalled item={item} after_ms={} reason=no-region-after-publish",
                elapsed.as_millis()
            );
            self.emit(
                "import_stalled",
                json!({"item": item, "afterMs": elapsed.as_millis() as u64, "pending": true}),
            );
        }
    }

    /// How long a pending stretch lasts before it is worth a line (3 s: a normal apply round trip).
    pub(super) const PENDING_REPORT_AFTER: std::time::Duration = std::time::Duration::from_secs(3);

    /// Whether to log a line for this pending stretch (pure, pins "once per stretch").
    /// `pending` is the OR of six components, so the log must say which one holds it.
    #[allow(dead_code)]
    pub(super) fn pending_report_due(elapsed: std::time::Duration, already_reported: bool) -> bool {
        elapsed >= Self::PENDING_REPORT_AFTER && !already_reported
    }

    /// Pending duration -> report tier (0 = none, 1 = 3 s, 2 = 10 s, 3 = 60 s): what the round is
    /// doing / which component holds it / still not converging.
    pub(super) fn pending_report_stage(elapsed: std::time::Duration) -> u8 {
        if elapsed >= std::time::Duration::from_secs(60) {
            3
        } else if elapsed >= std::time::Duration::from_secs(10) {
            2
        } else if elapsed >= Self::PENDING_REPORT_AFTER {
            1
        } else {
            0
        }
    }

    /// Maintain the pending timer and print the **six components** side by side when it lasts.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn note_pending_components(
        &self,
        pending: bool,
        generation: u64,
        applied: u64,
        host: bool,
        inventory: bool,
        analysis: bool,
        rendering: bool,
    ) {
        if !pending {
            *self.pending_since.lock_or_recover() = None;
            self.pending_report_stage.store(0, Ordering::Release);
            return;
        }
        let started = {
            let mut since = self.pending_since.lock_or_recover();
            *since.get_or_insert_with(Instant::now)
        };
        let elapsed = started.elapsed();
        let stage = Self::pending_report_stage(elapsed);
        if stage == 0 || stage <= self.pending_report_stage.load(Ordering::Acquire) {
            return;
        }
        self.pending_report_stage.store(stage, Ordering::Release);
        let requested = self.render_requested.load(Ordering::Acquire);
        // The first set bit of the six readings is "where it is stuck"; translate it to a word.
        let blocked = if host {
            "host"
        } else if inventory {
            "inventory"
        } else if analysis {
            "analysis"
        } else if rendering {
            "rendering"
        } else {
            "settle"
        };
        let level = if stage >= 2 {
            log::Level::Warn
        } else {
            log::Level::Debug
        };
        // Tell "computing" from "stuck": `assembly_pending` = roots waiting for re-assembly
        // (converges to 0), `queued_updates` = analysis receipts not yet consumed.
        let assembly_pending = self.pitch_assembly_pending.lock_or_recover().len();
        let queued_updates = self.analysis_updates.lock_or_recover().try_iter().count();
        // Third divider: batch progress itself (`3/52` moving is normal, a stuck number is not).
        let analysis_progress =
            hifishifter_kernel::pitch_analysis::batch_progress::get_clip_pitch_batch_progress()
                .map_or_else(
                    || "none".to_owned(),
                    |batch| {
                        format!(
                            "{}/{} ({:.0}%)",
                            batch.completed_clips,
                            batch.total_clips,
                            batch.progress * 100.0,
                        )
                    },
                );
        hifishifter_kernel::log_limiter::emit_limited_key(
            level,
            "state.pending.stuck",
            format_args!(
                "[state] pending for {:.1}s (stage={stage}, blocked={blocked}): generation={generation} applied={applied} host={} inventory={} analysis={} rendering={} requested={requested} assembly_pending={assembly_pending} queued_updates={queued_updates} analysis_progress={analysis_progress}",
                elapsed.as_secs_f32(),
                u8::from(host),
                u8::from(inventory),
                u8::from(analysis),
                u8::from(rendering),
            ),
        );
    }
}
