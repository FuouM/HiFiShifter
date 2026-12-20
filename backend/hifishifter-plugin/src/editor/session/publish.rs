//! Outbound publish-domain commands of `EditorSession`: outbound delivery of the UI timeline,
//! playhead and apply state, display waveform retention.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/session/publish.md

use super::*;
use hifishifter_kernel::sync::RwLockExt;
use hifishifter_plugin_core::sync;

/// Consecutive **complete** enumerations a clip may be absent before its display waveform is
/// dropped (a structural edit makes the inventory incomplete for 1-2 rounds).
pub(super) const WAVEFORM_MISS_ROUNDS: u8 = 3;
impl EditorSession {
    pub(in crate::editor) fn ui_clip_id(&self, native: &str) -> String {
        format!("{}{native}", self.namespace)
    }

    pub(in crate::editor) fn param_block_view_payload(&self, root: &str) -> Result<Value, String> {
        // Lock order: take the timeline snapshot and release it, then read document edits;
        // never take `edits` while holding the timeline lock.
        let timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone();
        if !timeline.tracks.iter().any(|track| track.id == root) {
            return Err("unknown root parameter line".into());
        }
        let native = root.strip_prefix(&self.namespace).unwrap_or(root);
        let edits = if let Some(document) = self.document() {
            document
                .edits
                .lock_or_recover_ranked(sync::LockRank::Edits)
                .param_block_edits
                .get(native)
                .cloned()
                .unwrap_or_default()
        } else {
            timeline
                .params_by_root_track
                .get(root)
                .map(|params| params.param_block_edits.clone())
                .unwrap_or_default()
        };
        let view = hifishifter_kernel::param_blocks::compose_param_block_view(
            &timeline,
            root,
            &edits,
            timeline.frame_period_ms(),
        )?;
        Ok(json!({
            "ok": true,
            "editRevision": view.edit_revision,
            "layoutKey": view.layout_key,
            "framePeriodMs": view.frame_period_ms,
            "blocks": view.blocks,
            "orphanCount": view.orphan_count,
            "analysisPending": view.analysis_pending,
            "curveRevision": self.authority_revision(),
            "edits": edits,
        }))
    }

    /// Rebuild and publish the clip index readable from the GUI thread. Call at every publish
    /// point where timeline content may have changed (an extra call is cheap, a missed one
    /// gives wrong gap closing / rename checks).
    pub(super) fn publish_ui_index(&self, timeline: &hifishifter_kernel::state::TimelineState) {
        let clips = timeline
            .clips
            .iter()
            .map(|clip| {
                let midi = clip.active_take().midi_take.as_ref();
                UiClip {
                    id: clip.id.clone(),
                    track_id: clip.track_id.clone(),
                    start_sec: clip.start_sec,
                    length_sec: clip.length_sec,
                    active_take_id: clip.active_take_id.clone(),
                    midi_pitch_source: midi.map(|data| data.pitch_source).unwrap_or_default(),
                    midi_preview: midi.map(|data| data.preview),
                }
            })
            .collect::<Vec<_>>();
        let index = UiIndex {
            clips,
            selected_track_id: timeline.selected_track_id.clone(),
            bpm: timeline.bpm,
        };
        *self.ui_index.lock_or_recover() = Arc::new(index);
    }

    pub(crate) fn ui_index(&self) -> Arc<UiIndex> {
        self.ui_index.lock_or_recover().clone()
    }

    /// Publish the host track snapshot **after an inventory projection** (empty without a
    /// document). Separate from `publish_ui_index` because its input (`document.ui_tracks`) only
    /// changes on re-projection. Re-keyed by `track.id` (editor id `host-track-{guid}`, see
    /// `UiTrack::id`), because `ui_tracks` is keyed by host GUID and lookups would silently miss.
    pub(in crate::editor) fn publish_host_tracks(&self) {
        let tracks = match self.document() {
            Some(document) => document
                .ui_tracks
                .lock_or_recover_ranked(sync::LockRank::UiTracks)
                .values()
                .map(|track| (track.id.clone(), track.clone()))
                .collect(),
            None => Default::default(),
        };
        *self.host_tracks.lock_or_recover() = Arc::new(tracks);
    }

    /// One track of the host inventory (cloned; `None` = not in this instance's inventory).
    /// Looked up by id so the caller never decides how long the lock lives.
    pub(crate) fn host_track(&self, id: &str) -> Option<crate::host::UiTrack> {
        self.host_tracks.lock_or_recover().get(id).cloned()
    }

    /// Install the document's composed display arrays into this timeline (read-only, no edit).
    pub(super) fn refresh_display_from_document(&self) {
        let Some(document) = self.document() else {
            return;
        };
        let Ok(view) = document.workspace_view() else {
            return;
        };
        {
            let mut timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            self.install_document_params(&mut timeline, view.params.as_ref());
        }
        // Tickets must advance together: this view is what the editor now reads; without syncing
        // `loaded`, the next commit's delta baseline lags a generation and render sees stale
        // edit/model/scope.
        if let Ok(versions) = document.editor_versions() {
            let mut loaded = self.loaded.lock_or_recover();
            if loaded.initialized {
                loaded.edit = versions.0;
                loaded.model = versions.1;
                loaded.scope = versions.2;
                loaded.view = Some(view);
            }
        }
        self.publish_timeline_derived();
    }

    /// Derived publish: lets GUI / render see the new arrays and never commits them as a user
    /// edit. The version (and `revision_bumps_publish`) advances only on a **real change**; this
    /// runs every round via `complete_cached_analysis`, and advancing unconditionally would be a
    /// self-exciting render loop (see `log_revision_bumps`).
    pub(super) fn publish_timeline_derived(&self) {
        let (clip_count, mut fingerprint) = {
            use std::hash::{Hash, Hasher};
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            let mut audio = std::collections::hash_map::DefaultHasher::new();
            // Render fingerprint, not the GUI one: its only reader is "re-render?", and render
            // inputs are curves, not analysis keys. Hashing key presence / strings made every
            // INVALIDATE or key-clearing reload advance it and queue identical renders. Curve
            // changes still advance it.
            hifishifter_kernel::state::timeline_render_fingerprint(&timeline).hash(&mut audio);
            // Baseline completion can affect audio even when an explicit pitch
            // edit stays unchanged, including Capture's derived dynamics.
            // `pitch_assembly_partial` stays: assembly is not settled, the curve is not final.
            let mut roots: Vec<_> = timeline.params_by_root_track.iter().collect();
            roots.sort_by_key(|(root, _)| *root);
            for (root, params) in roots {
                root.hash(&mut audio);
                params.pitch_assembly_partial.hash(&mut audio);
            }
            self.publish_ui_index(&timeline);
            (timeline.clips.len(), audio.finish())
        };
        self.clip_count.store(clip_count as u64, Ordering::Release);
        if let Some(document) = self.document() {
            fingerprint ^= document
                .editor_audio_revision
                .load(Ordering::Acquire)
                .rotate_left(31);
        }
        let changed = {
            let mut previous = self.derived_audio_fingerprint.lock_or_recover();
            if *previous == Some(fingerprint) {
                false
            } else {
                *previous = Some(fingerprint);
                true
            }
        };
        if changed {
            self.revision_bumps_publish.fetch_add(1, Ordering::Relaxed);
            self.timeline_revision.fetch_add(1, Ordering::AcqRel);
            self.render_requested.store(true, Ordering::Release);
        }
        self.notify_timeline();
    }

    /// Inventory structure and ordinary fades sync independently; add/remove is notified even
    /// when ARA is not ready, without clearing curves, selection or history. `adopt_view` is
    /// true only on the `refresh_host` path (a baseline swap is needed right after the patch);
    /// the call inside `ensure_loaded` passes false (the snapshot view overrides it at the end).
    pub(in crate::editor) fn refresh_ui_geometry(
        &self,
        document: &DocumentSession,
        adopt_view: bool,
    ) {
        let version = document.ui_geometry_revision.load(Ordering::Acquire);
        let presentation = document.presentation_revision.load(Ordering::Acquire);
        // Compare both generations: content may change while geometry does not (assembly
        // publish / source state / fade projection after write-back).
        if version == self.ui_geometry_version.load(Ordering::Acquire)
            && presentation == self.ui_presentation_version.load(Ordering::Acquire)
        {
            return;
        }
        // Freeze usable fades first, then merge the inventory; only the starting generation is
        // confirmed, later changes wait for the next round.
        let fades = document.ui_fade_projection().ok();
        let reverse_paths = self.loaded.lock_or_recover().reverse_paths.clone();
        // Fade publish readout (computed in the timeline scope, logged outside it).
        let mut fade_readout: Option<FadeReadout> = None;
        {
            let mut timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            self.retain_display_waveforms(&mut timeline, false);
            document.present_host_inventory(&mut timeline, &self.namespace);
            document.present_private_groups(&mut timeline, &self.namespace);
            // Same invariant as `ensure_loaded`: project host facts after the inventory, or the
            // incremental refresh mirrors the restored forward window again.
            document.project_host_take_facts_locked(&mut timeline);
            Self::restore_materialized_source_paths(&mut timeline, &reverse_paths);
            self.retain_display_waveforms(&mut timeline, true);
            // A patch, not a replacement (see `FadeProjection`): clips the host geometry cannot
            // speak for keep the inventory's host truth (a whole-timeline overwrite flashed every
            // fade to length 0 when assembly re-ran). muted / gain / take.gain are not copied:
            // `present_host_inventory` already wrote them and take gain is another knob
            // (`decorate_item_gain` contract).
            if let Some(projection) = fades {
                crate::editor::workspace::apply_fade_projection(
                    &mut timeline,
                    &projection,
                    &self.namespace,
                );
                fade_readout = Some(Self::fade_readout(&timeline, &projection));
            }
            self.publish_duration(timeline.project_sec);
            self.publish_ui_index(&timeline);
        }
        // Inventory just rewritten: publish the track snapshot (the host thread reads it).
        self.publish_host_tracks();
        // Log after releasing the timeline: `emit_limited_key` takes its own lock (see `sync`).
        if let Some(readout) = fade_readout {
            Self::emit_fade_readout(readout);
        }
        // Inventory now has this round's geometry: run one parameter geometry transaction, then
        // read the derived view; on failure the version is not advanced (same delta retried).
        let geometry_report = match document.reconcile_parameter_geometry() {
            Ok(report) => report,
            Err(error) => {
                // Rate limited: driven by the 20 ms view timer and the condition can last
                // seconds (3493 identical lines once drowned a field log).
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.geometry.deferred",
                    format_args!("[ara] parameter geometry deferred: {error}"),
                );
                return;
            }
        };
        // Geometry changed: re-assemble the original line at once (see `pitch_ledger`); a
        // geometry transaction is the only producer of "layout changed", so waiting for the GUI
        // to fetch parameters would leave the line and the reference F0 on the old layout.
        self.reassemble_pitch_after_geometry(&geometry_report.touched_roots);
        // Advance the version only after a **successful** adopt, or later rounds return early
        // forever on old arrays. Inventory and full load both rebuild Takes: same restore entry.
        {
            let edits = document.edits.lock_or_recover_ranked(sync::LockRank::Edits);
            let mut timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            self.restore_plugin_clip_state(&edits, &mut timeline);
        }
        let mut adopted = !adopt_view;
        // Take facts are geometry too: a changed direction / loop / window means the atlas
        // geometry changed, so the view (`edits.params`) and baseline must be rebuilt.
        if adopt_view {
            if let (Ok(view), Ok(versions)) =
                (document.workspace_view(), document.editor_versions())
            {
                let initialized = {
                    let mut loaded = self.loaded.lock_or_recover();
                    let initialized = loaded.initialized;
                    if initialized {
                        loaded.view = Some(view.clone());
                        loaded.edit = versions.0;
                        loaded.model = versions.1;
                        loaded.scope = versions.2;
                    }
                    initialized
                };
                if initialized {
                    // Write point B: a rebuilt view must land on the array the GUI reads, or
                    // "move item" leaves curves behind.
                    let roots = {
                        let mut timeline = self
                            .timeline
                            .lock_or_recover_ranked(sync::LockRank::Timeline);
                        // The view's params are the complete display (baseline + edits): install
                        // whole, mapping the id space (`install_document_params`).
                        self.install_document_params(&mut timeline, view.params.as_ref());
                        timeline.params_by_root_track.len()
                    };
                    adopted = true;
                    hifishifter_kernel::log_limiter::emit_limited_key(
                        log::Level::Warn,
                        "ara.projection",
                        format_args!(
                            "[ara] projection epoch={} roots={roots}",
                            self.ui_geometry_version.load(Ordering::Acquire)
                        ),
                    );
                }
            }
        }
        if adopted {
            // Same discipline as `ui_geometry_version`: advance after a successful projection;
            // re-read the presentation revision (a generation arriving meanwhile must wait).
            self.ui_geometry_version.store(version, Ordering::Release);
            self.ui_presentation_version
                .store(presentation, Ordering::Release);
        }
        // Geometry changed: re-emit reference curves (this incremental path must call
        // `emit_clip_pitch_data_if_changed`); after `reconcile_parameter_geometry` /
        // `install_document_params`, since curves are built from the new geometry.
        self.emit_clip_pitch_data_if_changed();
        self.notify_timeline();
    }

    /// Mute only revokes the playback assignment, not generated display waveforms; a take swap
    /// or real deletion does not guess from the old cache. Absence is not deletion (evict only
    /// after [`WAVEFORM_MISS_ROUNDS`] complete rounds), and recovery has two sources: the cache
    /// and the PCM identity in `edit_sources`.
    pub(super) fn retain_display_waveforms(&self, timeline: &mut TimelineState, restore: bool) {
        let Some(document) = self.document() else {
            return;
        };
        // Lock order as in `present_host_inventory`: `region_items`/`edit_sources` first, then
        // `ui_tracks`; reversed is a deadlock window.
        let pcm_by_item: std::collections::HashMap<
            String,
            crate::editor::media_identity::PcmFacts,
        > = {
            // Two layers: this round's region -> source edges and the grow-only `media_facts`.
            let mut facts: std::collections::HashMap<
                String,
                crate::editor::media_identity::PcmFacts,
            > = document
                .media_facts
                .lock_or_recover()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let pairs = document.item_source_pairs();
            let sources = document.edit_sources.lock_or_recover();
            pairs
                .into_iter()
                .filter_map(|(item, source)| {
                    let pcm = sources.get(&source)?;
                    Some((
                        item,
                        crate::editor::media_identity::PcmFacts {
                            source_id: source,
                            sample_rate: pcm.sample_rate,
                            channels: pcm.planes.len().max(1) as u16,
                            frames: pcm.planes.first().map(Vec::len).unwrap_or(0),
                            has_pcm: true,
                        },
                    ))
                })
                .for_each(|(item, entry)| {
                    facts.insert(item, entry);
                });
            facts
        };
        let complete = document.inventory_is_complete();
        let tracks = document.ui_tracks_snapshot();
        let mut cache = self.display_waveforms.lock_or_recover();
        let actual = tracks
            .values()
            .flat_map(|track| &track.items)
            .map(|item| {
                (
                    format!("{}ara-item-{}", self.namespace, item.geometry.item_id),
                    item.geometry.take_id.clone(),
                )
            })
            .collect::<HashMap<_, _>>();
        let before = cache.len();
        let mut evicted = 0usize;
        // "Not seen this round" is never deletion evidence (`ui_tracks` can empty out under
        // authorization jitter while `complete` stays true; a mute once wiped all waveforms).
        // The only deletion criterion: the clip is no longer on the timeline.
        let live_ids = timeline
            .clips
            .iter()
            .map(|clip| clip.id.clone())
            .collect::<std::collections::HashSet<_>>();
        cache.retain(|id, entry| match actual.get(id) {
            // In the inventory and same take: reset the absence count.
            Some(take) if *take == entry.0 => {
                entry.2 = 0;
                true
            }
            // Take changed: the old waveform belongs to another take, drop it (placeholder over
            // a wrong picture).
            Some(_) => {
                evicted += 1;
                false
            }
            None => {
                if !complete {
                    // An incomplete enumeration is no deletion evidence: skip eviction, no count.
                    entry.2 = 0;
                    return true;
                }
                if live_ids.contains(id) {
                    // Absent from the inventory but the clip exists (mute / jitter): keep the
                    // cache and reset the count.
                    entry.2 = 0;
                    return true;
                }
                entry.2 = entry.2.saturating_add(1);
                if entry.2 >= WAVEFORM_MISS_ROUNDS {
                    evicted += 1;
                    false
                } else {
                    true
                }
            }
        });
        let mut restored_from_pcm = 0usize;
        for clip in &mut timeline.clips {
            if !restore {
                // Collect: only clips in this round's inventory that have a source are candidates.
                if let (Some(take), true) = (actual.get(&clip.id), clip.source_path().is_some()) {
                    cache.insert(clip.id.clone(), (take.clone(), clip.clone(), 0));
                }
                continue;
            }
            // T-C3: any clip that lost its source this round reuses the last display waveform
            // (not only mute); the cache key includes the take GUID, so a swapped take never
            // reuses an old waveform. Recovery criterion: "this clip has no waveform now", not
            // "it has no source" (after un-mute `source_path` is restored while the cache was
            // evicted, leaving a clip with source but no waveform).
            if !clip
                .waveform_preview()
                .as_ref()
                .is_none_or(|p| p.is_empty())
            {
                continue;
            }
            if let Some((_, old, _)) = cache.get(&clip.id) {
                // Do not overwrite an existing source (the cache path may be older); fill gaps.
                if clip.source_path().is_none() {
                    clip.set_source_path(old.source_path().clone());
                }
                clip.set_duration_sec(old.duration_sec());
                clip.set_duration_frames(old.duration_frames());
                clip.set_source_sample_rate(old.source_sample_rate());
                clip.set_source_channels(old.source_channels());
                clip.set_waveform_preview(old.waveform_preview().clone());
                for current in &mut clip.takes {
                    if current.source_path.is_none() {
                        current.source_path = old.source_path().clone();
                    }
                    current.duration_sec = old.duration_sec();
                    current.duration_frames = old.duration_frames();
                    current.source_sample_rate = old.source_sample_rate();
                    current.source_channels = old.source_channels();
                    current.waveform_preview = old.waveform_preview().clone();
                }
                continue;
            }
            // Second source: the PCM identity held by this instance (a document-level fact via
            // `region -> audio_source -> edit_sources`).
            let Some(guid) = clip
                .id
                .strip_prefix(&format!("{}ara-item-", self.namespace))
            else {
                continue;
            };
            let Some(facts) = pcm_by_item.get(guid) else {
                continue;
            };
            // Do not overwrite an existing source: `facts.source_id` is an ARA persistent id, not
            // a file path; only usable when the clip has no source at all.
            if clip.source_path().is_none() {
                clip.set_source_path(Some(facts.source_id.clone()));
            }
            clip.set_source_sample_rate(Some(facts.sample_rate));
            clip.set_source_channels(Some(facts.channels));
            clip.set_duration_frames(Some(facts.frames as u64));
            clip.set_duration_sec(Some(if facts.sample_rate == 0 {
                0.0
            } else {
                facts.frames as f64 / f64::from(facts.sample_rate)
            }));
            for current in &mut clip.takes {
                facts.apply(current);
            }
            restored_from_pcm += 1;
        }
        // Print the names of clips without a waveform (at most 8; enough to tell a whole track
        // from scattered clips).
        let missing = timeline
            .clips
            .iter()
            .filter(|clip| {
                clip.waveform_preview()
                    .as_ref()
                    .is_none_or(|p| p.is_empty())
            })
            .map(|clip| {
                clip.id
                    .strip_prefix(&self.namespace)
                    .unwrap_or(&clip.id)
                    .to_owned()
            })
            .take(8)
            .collect::<Vec<_>>();
        let missing_total = timeline
            .clips
            .iter()
            .filter(|clip| {
                clip.waveform_preview()
                    .as_ref()
                    .is_none_or(|p| p.is_empty())
            })
            .count();
        // Edge triggered: called twice per publish (payload, render); dedupe by verdict.
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Debug,
            "hfs.waveform-cache",
            (
                before,
                cache.len(),
                evicted,
                restored_from_pcm,
                complete,
                missing_total,
                timeline.clips.len(),
            ),
            || {
                format!(
                    "[hfs] waveform cache: kept={} evicted={} restored_from_pcm={} complete={} missing={}/{} [{}]",
                    cache.len(),
                    evicted,
                    restored_from_pcm,
                    complete,
                    missing_total,
                    timeline.clips.len(),
                    missing.join(",")
                )
            },
        );
    }
    /// The host clock of this session: the document's for ARA, the owner's for Capture (the
    /// owner clock is loaded by `setupProcessing`, before any `process`). Capture has no
    /// document, and reading only the document clock pinned the cursor at 0.
    /// Write the project duration into both the local atomic and the host clock: `playback_state`
    /// (polling) reads the local one while pushed payloads are built from the clock by the GUI
    /// thread, and both channels must stay the same shape.
    pub(super) fn publish_duration(&self, seconds: f64) {
        self.project_duration
            .store(seconds.to_bits(), Ordering::Release);
        if let Some(clock) = self.host_clock() {
            clock.publish_duration(seconds);
        }
    }

    /// Read-only host atomic clock; the UI gets a fresh playback state even while a re-synthesis
    /// blocks the actor, without borrowing the edit timeline lock. The payload carries
    /// `position_source` because "position is 0" has four meanings (see `Provenance`).
    pub(in crate::editor) fn playback_state(&self) -> Value {
        let clock = self.host_clock();
        let view = clock.as_ref().map(|clock| clock.read_view());
        let (position, playing) =
            view.map_or((0., false), |view| (view.position_sec, view.playing));
        self.note_playhead_sample(playing);
        self.note_transport_stall(position, playing);
        let mut payload = json!({"ok":true,"is_playing":playing,"waiting_for_render":false,
            "target":if playing {Some("synthesized")} else {None},"base_sec":0.,
            "position_sec":position,"duration_sec":f64::from_bits(self.project_duration.load(Ordering::Acquire)),
            // Report honestly: "the position above comes from the host"; false when neither
            // clock exists, so the frontend knows that 0 is not "host at 0".
            "host_authoritative":clock.is_some()});
        if let Some(view) = view {
            payload["position_source"] = json!(view.provenance.as_str());
            payload["position_age_ms"] = json!(view.age_ms);
            payload["seek_pending"] = json!(view.seek_pending);
            // Both channels share one out-of-order criterion (a late push could otherwise pull
            // the cursor back).
            payload["sample_seq"] = json!(view.sample_seq);
        }
        payload
    }

    pub(in crate::editor) fn emit(&self, event: &str, payload: Value) {
        let document = self.document();
        let views = {
            // Filter only, never delete: removing a view is the job of `revoke_closed_views` /
            // `close`, which also close the reply port; a notification path must not change
            // session state.
            self.views
                .lock_or_recover()
                .values()
                .filter(|view| {
                    !view.sink.closed.load(Ordering::Acquire)
                        && view.route_is_live(document.as_ref())
                })
                .map(|view| view.sink.clone())
                .collect::<Vec<_>>()
        };
        for sink in views {
            sink.event(json!({"version":1,"viewId":sink.view_id,"event":event,"payload":payload}));
        }
    }

    /// Current version of "must parameter curves be re-fetched" (carried by the timeline
    /// payload). It lives on the session because both writers (`mark_dirty`,
    /// `note_analysis_baseline_published`) are there.
    pub(crate) fn params_revision(&self) -> u64 {
        self.params_revision.load(Ordering::Acquire)
    }

    /// Reuses the refresh event the GUI already subscribes to; shared track selection / curve
    /// changes make all views re-fetch one authoritative payload. No notification when content is
    /// unchanged ([`Self::published_fingerprint`]): the only exit of the notify -> re-fetch ->
    /// notify loop.
    pub(in crate::editor) fn mark_metadata_dirty(&self) {
        // See `timeline_revision`: the union of edits and publishes.
        self.timeline_revision.fetch_add(1, Ordering::AcqRel);
        // Mark dirty through the document-level list (`DocumentSession::mark_host_dirty`): the
        // list that `flush_all_dirty()` flushes; `view.route` and `live_links()` only coincide
        // when the view happened to register (symptom two, cause A).
        if let Some(document) = self.document() {
            document.mark_host_dirty();
        }
        // Mark the view's own link once more: `mark_host_dirty` cannot see a link that is not
        // bound yet; marking twice is idempotent.
        let views = self.views.lock_or_recover();
        for view in views.values() {
            if let Some((link, _)) = &view.route {
                link.mark_dirty();
            }
        }
    }

    pub(in crate::editor) fn notify_timeline(&self) -> bool {
        let fingerprint = self.published_fingerprint();
        {
            let mut last = self.notified_fingerprint.lock_or_recover();
            if *last == Some(fingerprint) {
                return false;
            }
            *last = Some(fingerprint);
        }
        self.host_version.fetch_add(1, Ordering::AcqRel);
        self.emit(
            "plugin_host_changed",
            json!({"version":self.host_version.load(Ordering::Acquire)}),
        );
        true
    }

    pub(super) fn emit_state(&self) {
        let state = self.state();
        // Store the cache first, then deliver (delivery can fail); the cache is the only read
        // source of the 250 ms poll and must always have an answer.
        self.store_apply_state(&state);
        self.emit("plugin_apply_state", state);
    }

    /// Recompute the state now and cache it (construction, command end, render stage change).
    pub(crate) fn publish_apply_state(&self) {
        let state = self.state();
        self.store_apply_state(&state);
    }

    fn store_apply_state(&self, state: &Value) {
        let mut cache = self.apply_cache.write_or_recover();
        *cache = Some(std::sync::Arc::new(state.clone()));
    }

    /// Lock-free read source of the state snapshot (GUI thread): answers `busy` without a cache
    /// instead of computing (computing means the timeline/document locks that deadlock with edit
    /// commands; one extra poll beat is better than an ABBA on the GUI thread).
    pub(crate) fn apply_state(&self) -> Value {
        let cached = self.apply_cache.read_or_recover().clone();
        let Some(mut state) = cached.map(|state| (*state).clone()) else {
            return Self::busy_apply_state();
        };
        // The five render readings must be recomputed on every read (the cache only reflects the
        // last command end, and the poll asks "rendering NOW?"): atomics / leaf locks, cost like
        // an `Arc` clone; the rest is still computed by the actor at command end.
        let readout = self.render_readout();
        // `audible_state` must be recomputed together with `render_audible_stale` (two of its
        // four tiers depend on the render readings), or one payload contradicts itself.
        let cached_analysis_pending = state
            .get("analysis_pending")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let audible_state = if !readout.serviceable {
            "preparing"
        } else if readout.audible_stale() {
            "stale"
        } else if cached_analysis_pending {
            "awaiting-analysis"
        } else {
            "current"
        };
        if let Some(object) = state.as_object_mut() {
            object.insert("rendering_active".into(), json!(readout.visible));
            object.insert("render_progress".into(), json!(readout.progress));
            object.insert("render_pass".into(), json!(readout.ticket));
            object.insert("render_stage".into(), json!(readout.stage));
            object.insert(
                "render_audible_stale".into(),
                json!(readout.audible_stale()),
            );
            object.insert("audible_state".into(), json!(audible_state));
        }
        state
    }

    /// Same-shape payload for "state not computed yet": `busy`, not an error (a freshly
    /// inserted session is no fault; the frontend only learns one extra `busy` bit).
    pub(crate) fn busy_apply_state() -> Value {
        json!({
            "mode": "ara",
            "generation": 0,
            "applied_generation": 0,
            "pending": false,
            "analysis_pending": false,
            "rendering_active": false,
            "host_version": 0,
            "error": Value::Null,
            "connected": true,
            "ready": false,
            "busy": true,
        })
    }
}
