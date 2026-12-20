//! Host-interaction commands of `EditorSession`: adopting and refreshing host selection /
//! playhead / clock, stall watchdog, capture edit serialization and host write-back queue.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/session/host.md

use super::*;
use hifishifter_plugin_core::sync::{self, DOCUMENT_TRANSACTION};
impl EditorSession {
    pub(in crate::editor) fn move_private_track(
        &self,
        id: &str,
        index: usize,
        parent: Option<String>,
    ) -> Result<(), String> {
        let before = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone();
        if !before.tracks.iter().any(|track| track.id == id) || index > 10000 {
            return Err("unknown private track or invalid index".into());
        }
        let mut candidate = before.clone();
        candidate.move_track(id, index, parent.clone());
        if candidate
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap()
            .parent_id
            != parent
        {
            return Err("private track parent is missing or cyclic".into());
        }
        // Capture: tracks are ours and parent/child edges **are** the authority; record history
        // once and notify, without the host grouping channel (it writes the host undo stack).
        let Some(document) = self.document() else {
            self.checkpoint_timeline(&before, HistoryOp::MoveTrack);
            *self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline) = candidate;
            self.mark_dirty();
            self.render_requested.store(true, Ordering::Release);
            self.schedule_analysis();
            self.notify_timeline();
            return Ok(());
        };
        let groups = crate::editor::private_groups::TrackGroups::capture(
            &candidate,
            &document.group_aliases(&self.namespace),
        )?;
        let versions = document.editor_versions()?;
        let selected = candidate
            .selected_clip_id
            .as_deref()
            .map(|id| id.strip_prefix(&self.namespace).unwrap_or(id).to_owned());
        let (_, grouped) = document.private_parameter_views(selected, Some(&groups))?;
        let revision = {
            let _transaction = document
                .transaction
                .lock_or_recover_named(DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
            let mut edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
            if (
                edits.revision,
                document.revision.load(Ordering::Acquire),
                document.scope_revision.load(Ordering::Acquire),
            ) != versions
            {
                return Err("Conflict: host changed during private track grouping".into());
            }
            let revision = edits
                .revision
                .checked_add(1)
                .ok_or("edit revision exhausted")?;
            edits.groups = groups;
            edits.revision = revision;
            revision
        };
        candidate.params_by_root_track = grouped
            .params_by_root_track
            .into_iter()
            .map(|(root, params)| (format!("{}{root}", self.namespace), params))
            .collect();
        self.checkpoint_timeline(&before, HistoryOp::MoveTrack);
        *self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline) = candidate;
        {
            let view = document.workspace_view()?;
            let mut loaded = self.loaded.lock_or_recover();
            loaded.edit = revision;
            loaded.view = Some(view);
        }
        self.mark_dirty();
        self.render_requested.store(true, Ordering::Release);
        self.schedule_analysis();
        self.notify_timeline();
        Ok(())
    }

    pub(in crate::editor) fn capture_owner(
        &self,
    ) -> Option<Arc<crate::render::extension::ExtensionOwner>> {
        match &self.backing {
            SessionBacking::Capture(owner) => owner.upgrade(),
            SessionBacking::Ara(_) => None,
        }
    }

    /// Refresh the non-ARA host MIDI workspace (reads the NativeHost UI inventory only). ARA
    /// returns `Ok(false)` (the inventory projection owns it), Capture returns `Ok(true)`.
    pub(crate) fn refresh_host_midi_workspace(
        &self,
        owner: &Arc<crate::render::extension::ExtensionOwner>,
    ) -> Result<bool, String> {
        if !self.is_capture() {
            return Ok(false);
        }
        let host = owner
            .native_host()
            .ok_or("host MIDI requires a native host")?;
        let authorized = || !owner.is_closed();
        self.host_midi.refresh(&host, &authorized, &[])?;
        Ok(true)
    }

    pub(crate) fn host_midi_target(&self, clip_id: &str) -> Option<crate::host::HostMidiTarget> {
        self.host_midi.find(clip_id)
    }

    /// The path of this clip's most recent MIDI read. It belongs to the session, not the
    /// snapshot: the capability bit `expression_round_trip` depends on the host read path, which
    /// only the inventory snapshot knows. ARA has no workspace and returns `None`.
    pub(crate) fn host_midi_read_path(
        &self,
        clip_id: &str,
    ) -> Option<crate::host::reaper::MidiReadPath> {
        let bare = clip_id.strip_prefix(&self.namespace).unwrap_or(clip_id);
        self.host_midi
            .find(bare)
            .and_then(|target| target.snapshot)
            .map(|snapshot| snapshot.read_path)
    }

    /// The **write** target in a non-ARA workspace; an unwritable host gets the same error as the
    /// capability bit (the command layer sees one verdict, not two criteria).
    pub(crate) fn host_midi_write_target(
        &self,
        clip_id: &str,
    ) -> Result<crate::host::HostClipTarget, String> {
        let target = self
            .host_midi
            .find(clip_id)
            .ok_or("host MIDI target unavailable")?;
        if !target.writable {
            return Err("host MIDI write is unavailable".into());
        }
        Ok(target.target)
    }

    /// The MIDI clipboard payload for a GUID; the lock covers one clone only and is never held
    /// across host callbacks (see `check-host-thread-locks`).
    pub(crate) fn clipboard_midi_payload(&self, guid: &str) -> Option<Vec<u8>> {
        let cache = self.clipboard_midi.lock_or_recover();
        cache
            .iter()
            .find(|(id, _)| id == guid)
            .map(|(_, bytes)| bytes.clone())
    }

    /// Seed "the pitch source of this new item" into the document edit table. Must be synchronous:
    /// the host does not store it and the next inventory projection overwrites `midi_take`; the
    /// lock covers one `BTreeMap` insert.
    pub(crate) fn seed_midi_pitch_source(
        &self,
        item_guid: &str,
        state: hifishifter_kernel::midi_take::PitchSourceState,
    ) {
        let Some(document) = self.document() else {
            return;
        };
        document
            .edits
            .lock_or_recover_ranked(sync::LockRank::Edits)
            .midi_pitch_sources
            .insert(
                crate::state_channel::midi_clip_pitch_source_key(&format!("ara-item-{item_guid}")),
                state,
            );
    }

    pub(crate) fn host_midi_track_target(
        &self,
        track_id: &str,
    ) -> Option<crate::host::HostTrackTarget> {
        let bare = track_id.strip_prefix(&self.namespace).unwrap_or(track_id);
        self.host_midi.track_target(bare)
    }

    /// Whether the timeline holds **saveable user content** (does not require `is_loaded`: after
    /// `setState` and before the actor's first load the live edits are the authority).
    pub(crate) fn has_live_capture_edits(&self) -> bool {
        let timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        !timeline.params_by_root_track.is_empty()
            || !timeline.tracks.is_empty()
            || !timeline.project_scale_notes.is_empty()
            || timeline.tempo_map.is_some()
            || !timeline.disabled_group_ids.is_empty()
            || timeline.clips.iter().any(|clip| {
                clip.takes
                    .iter()
                    .any(|take| take.syllable_analysis.is_some())
            })
    }

    /// Stable-id prefix used by the current editor session's timeline.
    pub(crate) fn link_namespace(&self) -> &str {
        &self.namespace
    }

    /// Applies the two user-owned shapes from a Capture host-link edit.
    pub(crate) fn apply_link_edits(
        &self,
        params: &std::collections::BTreeMap<String, TrackParamsState>,
        tracks: &[Track],
    ) -> Result<(), String> {
        link_edits::apply(self, params, tracks)
    }

    /// Serialize the **user-owned** part of the timeline (Capture archive). Geometry is
    /// re-projected from the capture store (old geometry would point at missing audio; see
    /// `editor::capture_edits`). No form check here so "is it user content" has one definition.
    pub(crate) fn serialize_capture_edits(&self) -> Result<Vec<u8>, String> {
        crate::editor::capture_edits::capture(
            &self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline),
            &self.namespace,
        )
        .encode()
    }

    /// Serialize the **restore payload** while no timeline is loaded yet; otherwise saving again
    /// without opening the window would overwrite the restored curves with defaults.
    pub(crate) fn serialize_pending_capture_edits(&self) -> Option<Vec<u8>> {
        self.pending_capture_edits
            .lock_or_recover()
            .as_ref()
            .and_then(|edits| edits.encode().ok())
    }

    /// Stash user content restored from the component state until the next timeline load. Only
    /// stashed: `load_capture_timeline` rebuilds the whole timeline, so content written earlier
    /// would be overwritten or fight the `kept` mechanism.
    pub(crate) fn stash_serialized_capture_edits(&self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        let edits = crate::editor::capture_edits::CaptureEdits::decode(bytes)?;
        *self.pending_capture_edits.lock_or_recover() = Some(edits);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn staged_capture_edit_roots(&self) -> Vec<String> {
        self.pending_capture_edits
            .lock_or_recover()
            .as_ref()
            .map(|edits| edits.params_by_root_track.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Whether the host undo stack is in flight ("the host is writing, do not cut in"). Always
    /// false for Capture (every write there is ours); a missing document is no reason.
    pub(super) fn host_write_pending(&self) -> bool {
        match self.document() {
            Some(document) => document.host_undo.pending.load(Ordering::Acquire),
            None => !self.is_capture(),
        }
    }

    /// Move the host editor-view selection into the timeline (A5: `notifySelection` -> plugin
    /// selection). Overrides only when the host selection **changed** (the contract is a
    /// notification, `ARAInterface.h:3646-3655`); takes the first object (sorted by importance,
    /// first is focused, `:3685-3689`); does nothing when it cannot be resolved (the selected
    /// clip may be destroyed, `:3693-3694`): keep the plugin's own selection, do not clear.
    pub(super) fn apply_host_selection(&self, timeline: &mut TimelineState) {
        let Ok(document) = self.document().ok_or(()) else {
            return;
        };
        let focused = document.renderer_owners().into_iter().find_map(|owner| {
            let selection = owner.host_view_selection()?;
            selection
                .playback_regions()
                .iter()
                .find_map(|key| document.clip_id_for(*key as u64))
        });
        self.adopt_host_selection(timeline, focused);
    }

    /// The adoption criterion (pure logic): only a selection differing from the last overrides.
    pub(super) fn adopt_host_selection(
        &self,
        timeline: &mut TimelineState,
        observed: Option<String>,
    ) {
        let mut applied = self.host_selection.lock_or_recover();
        if *applied == observed {
            return;
        }
        *applied = observed.clone();
        if let Some(clip_id) = observed {
            log::debug!(
                "[ara] host editor selection focused clip {clip_id}; adopting it as the                  plugin selection"
            );
            timeline.selected_clip_id = Some(clip_id);
        }
    }

    /// Stable model changes are read in the background; pending curves are kept on a real
    /// conflict, never silently force-reloaded.
    pub(super) fn refresh_host(&self) {
        let Some(document) = self.document() else {
            return;
        };
        let (initialized, edit, model, scope, audio) = {
            let loaded = self.loaded.lock_or_recover();
            (
                loaded.initialized,
                loaded.edit,
                loaded.model,
                loaded.scope,
                loaded.audio,
            )
        };
        if !initialized {
            // T4: one failure must not become permanent: `initialized` is only set after a
            // successful `ensure_loaded`, so retry slowly (1 s); the success path is unchanged.
            let due = {
                let mut next = self.initial_retry_at.lock_or_recover();
                match *next {
                    Some(at) if at > Instant::now() && !self.source_files.finished() => false,
                    _ => {
                        *next = Some(Instant::now() + Duration::from_secs(1));
                        true
                    }
                }
            };
            if due {
                if let Err(error) = self.ensure_loaded(false) {
                    if error.starts_with("Conflict") || error.starts_with("Unsupported") {
                        let changed = {
                            let mut current = self.error.lock_or_recover();
                            let changed = current.as_deref() != Some(error.as_str());
                            *current = Some(error);
                            changed
                        };
                        if changed {
                            self.emit_state();
                        }
                    }
                }
            }
            return;
        }
        *self.initial_retry_at.lock_or_recover() = None;
        // Settle assembly first, then project: `refresh_ui_geometry` reads the assembled document
        // timeline, and a flag may have just been set with its safe point not yet run (the
        // reverse order would push the presentation revision past an unseen generation).
        // `flush_pending_assembly` uses `try_transaction` and retries next tick.
        document.flush_pending_assembly();
        self.refresh_ui_geometry(&document, true);
        // During a short native-media Undo window, answer the GUI structure first; audio
        // materialization waits for the background load after the write ends.
        if !document.host_undo.pending.load(Ordering::Acquire)
            && (document.editor_audio_revision.load(Ordering::Acquire) != audio
                || document
                    .editor_versions()
                    .is_ok_and(|versions| versions != (edit, model, scope)))
        {
            if let Err(error) = self.ensure_loaded(false) {
                if error.starts_with("Conflict") || error.starts_with("Unsupported") {
                    let changed = {
                        let mut current = self.error.lock_or_recover();
                        let changed = current.as_deref() != Some(error.as_str());
                        *current = Some(error);
                        changed
                    };
                    if changed {
                        self.emit_state();
                    }
                }
            }
        }
        // Host musical context: BPM and time signature are read-only host authority from the
        // VST3 process context; locks are taken separately (not nested) and merged into one
        // change notification.
        let tempo_changed = match document.clock.tempo() {
            Some(tempo) => {
                let mut timeline = self
                    .timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline);
                let changed = (timeline.bpm - tempo).abs() > 1e-6;
                timeline.bpm = tempo;
                changed
            }
            None => false,
        };
        // The time signature is written too (it was parsed in `audio_abi` but never read, so the
        // UI showed the project default which the user cannot change).
        let meter_changed = match document.clock.time_signature() {
            Some((numerator, denominator)) => {
                let mut project = self.project.lock_or_recover();
                // Clamp like `normalize_tempo_map` so out-of-range host readings never enter
                // project state.
                let numerator = (numerator as u32).clamp(1, 32);
                let denominator = (denominator as u32).clamp(1, 32);
                let changed = project.beats_per_bar != numerator
                    || project.time_signature_denominator != denominator;
                project.beats_per_bar = numerator;
                project.time_signature_denominator = denominator;
                changed
            }
            None => false,
        };
        if tempo_changed || meter_changed {
            self.host_version.fetch_add(1, Ordering::AcqRel);
            self.emit(
                "plugin_host_changed",
                json!({"version":self.host_version.load(Ordering::Acquire)}),
            );
        }
        // Document-level host musical reading: the **host axis** for Tempo Map scale points
        // (see `DocumentSession::host_meter`); per-view `timeline.bpm` is GUI display only.
        // Thresholded: float noise would change the projection cache key every round and make
        // every callback a full reload.
        {
            let mut meter = document.host_meter.lock_or_recover();
            if let Some(tempo) = document.clock.tempo() {
                if tempo.is_finite() && tempo > 0. && (meter.bpm - tempo).abs() > 1e-6 {
                    meter.bpm = tempo;
                }
            }
            if let Some((numerator, denominator)) = document.clock.time_signature() {
                let numerator = (numerator as u32).clamp(1, 32);
                let denominator = (denominator as u32).clamp(1, 32);
                // Clamp the denominator like `normalize_tempo_map`.
                let denominator = if matches!(denominator, 1 | 2 | 4 | 8 | 16 | 32) {
                    denominator
                } else {
                    4
                };
                if meter.numerator != numerator || meter.denominator != denominator {
                    meter.numerator = numerator;
                    meter.denominator = denominator;
                }
            }
        }
        // T6: end-of-heartbeat self-check: when stuck, leave an attributable readout.
        self.report_stuck_if_needed();
    }

    /// T6: write "stuck" as an attributable readout: every silent early exit becomes a named
    /// number (verdict / region / source / authorization / publish / failure / session / dirty
    /// period). Rate limited by `emit_limited_key`; `refresh_host` is the actor heartbeat.
    fn report_stuck_if_needed(&self) {
        let Some(document) = self.document() else {
            return;
        };
        let Some(verdict) = document.input_verdict() else {
            return;
        };
        if verdict == crate::render::document::InputVerdict::Ready {
            return;
        }
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.stuck",
            format_args!("[ara] stuck: {}", document.stuck_report()),
        );
    }

    pub(super) fn host_clock(&self) -> Option<Arc<crate::render::transport::TransportClock>> {
        match self.document() {
            Some(document) => Some(document.clock.clone()),
            // The Capture branch is defined once, in the owner's `host_clock`.
            None => self.capture_owner()?.host_clock(),
        }
    }

    /// The GUI reads the real host clock and drives no device; without a process context the
    /// local view cursor is kept.
    pub(in crate::editor) fn transport(&self) -> (f64, bool) {
        match self.host_clock() {
            Some(clock) => {
                let view = clock.read_view();
                // Stale falls back to the local cursor: the residue is the last observation, not
                // "where now" (same handling as "no clock").
                if view.provenance == crate::render::transport::Provenance::Stale && !view.playing {
                    return (
                        self.timeline
                            .lock_or_recover_ranked(sync::LockRank::Timeline)
                            .playhead_sec,
                        false,
                    );
                }
                (view.position_sec, view.playing)
            }
            None => (
                self.timeline
                    .lock_or_recover_ranked(sync::LockRank::Timeline)
                    .playhead_sec,
                false,
            ),
        }
    }

    /// The fade axis only decorates the JSON sent to the GUI, never algorithm state, undo
    /// history or audio cache keys.
    pub(in crate::editor) fn decorate_host_fades(&self, payload: &mut Value) {
        if let Some(document) = self.document() {
            document.decorate_host_fades(payload, &self.namespace);
        }
    }

    /// Host audio readout: same path as `decorate_host_fades` plus a language-neutral class field.
    pub(in crate::editor) fn decorate_host_audio(&self, payload: &mut Value) {
        if let Some(document) = self.document() {
            document.decorate_host_audio(payload);
        }
    }

    /// Position frozen while playing: leave an attributable readout (source + age + seek window;
    /// rate limited, at most one line per 10 s).
    pub(super) fn note_transport_stall(&self, position: f64, playing: bool) {
        if !playing {
            *self.transport_stall.lock_or_recover() = None;
            return;
        }
        let now = Instant::now();
        let stalled = {
            let mut stall = self.transport_stall.lock_or_recover();
            match stall.as_mut() {
                Some((last, since)) if (*last - position).abs() < 1e-4 => {
                    if now.duration_since(*since) < Duration::from_secs(1) {
                        false
                    } else {
                        *since = now;
                        true
                    }
                }
                _ => {
                    *stall = Some((position, now));
                    false
                }
            }
        };
        if !stalled {
            return;
        }
        if let Some(clock) = self.host_clock() {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "transport.stuck",
                format_args!(
                    "[transport] the playhead has not moved for over a second while the host is playing: {}",
                    clock.diagnostics()
                ),
            );
        }
    }

    pub(super) fn note_playhead_sample(&self, playing: bool) {
        if !playing {
            *self.playhead_gaps.lock_or_recover() = PlayheadGaps::default();
            return;
        }
        let now = Instant::now();
        let mut gaps = self.playhead_gaps.lock_or_recover();
        let Some(last) = gaps.last.replace(now) else {
            return;
        };
        let gap_ms = now.duration_since(last).as_millis().min(u32::MAX as u128) as u32;
        gaps.samples += 1;
        gaps.max_ms = gaps.max_ms.max(gap_ms);
        gaps.recent.push_back(gap_ms);
        if gaps.recent.len() > 256 {
            gaps.recent.pop_front();
        }
        if gaps.samples < 64 || now.duration_since(gaps.reported_at) < Duration::from_secs(10) {
            return;
        }
        gaps.reported_at = now;
        gaps.samples = 0;
        let mut sorted: Vec<u32> = gaps.recent.iter().copied().collect();
        sorted.sort_unstable();
        let p95 = sorted.get(sorted.len() * 95 / 100).copied().unwrap_or(0);
        let max = gaps.max_ms;
        gaps.max_ms = 0;
        drop(gaps);
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "playhead.samples",
            format_args!("[playhead] samples: gap_max={max}ms gap_p95={p95}ms"),
        );
    }
}
