//! ARA render inputs: geometry and PCM come from the live host document.
use super::*;
use hifishifter_plugin_core::sync;

impl ExtensionOwner {
    /// The caller freezes geometry/params/PCM in a short transaction; copies only this
    /// renderer's authorized sources and does not synthesize.
    pub(crate) fn ara_render_input(
        &self,
        document: &super::document::DocumentSession,
        edits: &crate::state_channel::EditState,
        edited: bool,
    ) -> Result<(Vec<u64>, super::input::RenderInput), String> {
        if !document.model_settled.load(Ordering::Acquire) {
            return Err(format!(
                "{}; {}",
                crate::editor::errors::HOST_PCM_UNAVAILABLE,
                crate::editor::errors::HOST_MODEL_NOT_READY
            ));
        }
        let keys = self.assigned_regions().map_err(|e| e.to_string())?;
        let mut timeline = self.assigned_timeline(document)?;
        // Authorized tracks keep the kernel's global solo/parent-chain verdict; clips are only
        // this renderer's assigned regions. Tracks come from the per-model-settle cache (one
        // `Arc` clone, see `refresh_workspace_tracks_locked`); without a cache (first round /
        // timeline unpublished) fall back to `workspace_timeline_locked` (slow but correct).
        timeline.tracks = match document.workspace_tracks() {
            Some(tracks) => (*tracks).clone(),
            None => document.workspace_timeline_locked()?.tracks,
        };
        // Seed host take facts here too: the render path bypasses the clip filtering of
        // `workspace_timeline_locked`, and ARA has no direction/loop-source/channel-mode
        // (`ara::mapping::LOST_FIELDS`); unseeded, reversed clips render forward. Same rule as
        // scale seeding (`project_scale_notes`).
        document.project_host_take_facts_locked(&mut timeline);
        // Geometry must come from the same inventory (see `project_host_item_geometry_locked`):
        // moving an item causes no ARA settle, so `document.timeline` lags; without the
        // override the GUI moves and the sound does not.
        document.project_host_item_geometry_locked(&mut timeline);
        let mut resolved = edits.clone();
        resolved.reconcile(&document.track_bindings.lock_or_recover())?;
        resolved.apply(&mut timeline);
        // Render and GUI share one source: derived originals live only in the baseline layer
        // (`DocumentSession::baseline`); without them `project_local` gets an empty
        // `pitch_orig`. Install after apply (apply creates the root's parameter entries).
        document.install_baseline_locked(&mut timeline);
        // Edits without a baseline must not render: no source pitch means the curve is applied
        // to a reference-less chain and the output equals the input. Wait for analysis.
        {
            let baseline = document.baseline_snapshot();
            for (root, params) in timeline.params_by_root_track.iter() {
                // Check both sources: edits may be in the authority (normal) or only in the
                // display arrays (old save restore, app import); either present with no
                // baseline => wait. Only these two count: `pitch_edit` is the analysis target
                // curve when unedited, so non-empty does not mean user-modified. Authority is
                // the anchor layer in the authority table plus `pitch_edit_user_modified`.
                // Read the frozen `edits` snapshot, never re-lock `document.edits`: the caller
                // may hold that lock and `Mutex` is not reentrant (self-deadlock).
                let edited = edits
                    .authority
                    .root(root)
                    .is_some_and(|authority| !authority.is_empty())
                    || params.pitch_edit_user_modified;
                let baseline_usable = baseline.get(root).is_some_and(|entry| entry.is_ready())
                    || params.pitch_orig.iter().any(|value| *value > 0.0)
                    || params.pitch_edit.iter().any(|value| *value > 0.0);
                if edited && !baseline_usable {
                    return Err(format!(
                        "{}; pitch analysis pending for root {root}",
                        crate::editor::errors::CONFLICT_PREFIX
                    ));
                }
            }
        }
        if !resolved.groups.is_empty() {
            // An empty parent track can host the parameter-group algorithm; do not add its audio
            // clips or mix in other renderers' regions.
            let mut grouped_view = timeline.clone();
            document.project_private_group_view(&mut grouped_view, &resolved)?;
            timeline.tracks = grouped_view.tracks;
            for track in &mut timeline.tracks {
                track.parent_id = None;
            }
            resolved.groups.processing_settings(
                &mut timeline,
                &document.group_aliases(""),
                &std::collections::BTreeSet::new(),
            );
        }
        let geometry = document.regions.lock_or_recover();
        // A vanished region is skipped, not fatal (one missing key used to fail the whole
        // `ara_render_input` and freeze the sound on the old snapshot). `keys` and `regions`
        // must keep the same length and order (both enter `RenderInput`), so filter both.
        let mut resolved_keys = Vec::with_capacity(keys.len());
        let mut regions = Vec::with_capacity(keys.len());
        let mut vanished = 0_usize;
        for key in &keys {
            match geometry.get(key) {
                Some(region) => {
                    resolved_keys.push(*key);
                    regions.push(region.clone());
                }
                None => vanished += 1,
            }
        }
        drop(geometry);
        if vanished > 0 {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.capture.vanished-region",
                format_args!(
                    "[ara] {vanished} assigned region(s) are gone from the model this round; \
                     they are omitted from the render input"
                ),
            );
        }
        let keys = resolved_keys;
        let stretch = regions.iter().any(|region| {
            (region.duration_in_modification_time - region.duration_in_playback_time).abs() > 1e-9
        });
        let owned_fade = regions.iter().any(|region| {
            region.has_content_based_fade_at_head || region.has_content_based_fade_at_tail
        });
        if owned_fade {
            document.project_audio_fades_locked(&mut timeline, &resolved)?;
        }
        // Reversed clips must go through the kernel: plain clips use the `mix_plain_regions`
        // passthrough (`RenderInput.timeline = None`), but ARA gives forward PCM and reversal
        // only happens in the kernel's `render_mixdown_internal`.
        let reversed_clip = timeline.clips.iter().any(|clip| clip.reversed());
        // The same applies while host facts have not arrived (direction / loop source / channel
        // mode are not expressible in ARA, `ara::mapping::LOST_FIELDS`). The condition is
        // "native extension present and inventory not yet arrived", not "inventory empty":
        // ARA-only hosts gain nothing from forcing the kernel.
        let facts_pending =
            self.native_host().is_some() && document.ui_tracks_snapshot().is_empty();
        let kernel_render = edited
            || !resolved.authority.is_pristine()
            || stretch
            || owned_fade
            || reversed_clip
            || !resolved.groups.is_empty()
            || facts_pending;
        let clip_parameters = document.compose_clip_params_locked(&timeline, &resolved)?;
        let available = if kernel_render {
            document.edit_sources.lock_or_recover()
        } else {
            document.sources.lock_or_recover()
        };
        let sources = regions
            .iter()
            .map(|region| region.audio_source_persistent_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|id| available.get(&id).map(|pcm| (id.clone(), pcm.clone())))
            .collect();
        Ok((
            keys,
            super::input::RenderInput {
                timeline: kernel_render.then_some(timeline),
                regions,
                sources,
                // Project rate reported by the host; without kernel rendering `mix_plain_regions`
                // needs it to fold host "project-rate seconds" back to source seconds (see
                // `RenderInput::project_sample_rate`).
                project_sample_rate: Some(self.setup_sample_rate()).filter(|rate| *rate > 0.0),
                clip_parameters,
                window: None,
                gain_scope: hifishifter_kernel::gain::GainScope::HostOwned,
            },
        ))
    }

    /// Selects the actually assigned regions from the host timeline instead of letting every
    /// processor mix the whole document.
    pub(super) fn assigned_timeline(
        &self,
        document: &super::document::DocumentSession,
    ) -> Result<hifishifter_kernel::state::TimelineState, String> {
        let keys = self.assigned_regions().map_err(|e| e.to_string())?;
        // Without an identity, derive it from the region key (see `clip_id_for`): region
        // assignment precedes the `clip_ids` recompute and rendering must not fail in that
        // window. An invalid key (`clip_id_for` returns `None` only for key==0) is skipped, not
        // fatal: failing `assigned_timeline` would block snapshots and state saving, since it
        // is the shared entry of `ara_render_input` / `merge_pending_restore` / `encode_state`.
        let mut invalid_keys = 0_usize;
        let ids = keys
            .iter()
            .filter_map(|key| match document.clip_id_for(*key) {
                Some(id) => Some(id),
                None => {
                    invalid_keys += 1;
                    None
                }
            })
            .collect::<BTreeSet<_>>();
        if invalid_keys > 0 {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.assigned.invalid-region-key",
                format_args!(
                    "[ara] {invalid_keys} assigned region(s) have no usable key this round; \
                     they are omitted from the render input"
                ),
            );
        }
        let mut timeline = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone()
            .ok_or("host timeline unavailable")?;
        if let Some(tempo) = document.clock.tempo() {
            timeline.bpm = tempo;
        }
        // Seed the scale here too: the render path bypasses the clip branch of
        // `workspace_timeline_locked` (it only borrows its `tracks`); seeding only there leaves
        // the default C major ("UI shows Gb, kernel renders C").
        document.project_plugin_musical_context_locked(&mut timeline);
        timeline.clips.retain(|clip| ids.contains(&clip.id));
        // Tracks with an assigned sequence but no clip stay (empty folder tracks, muted-only or
        // PCM-unauthorized children): they are parameter roots, matching `add_group_view_tracks`.
        // No unrelated tracks leak: the edge comes only from the host's real
        // `createRegionSequence` keys (`sequence_track_index`) of sequences this owner holds;
        // never invent tracks from name/position/index.
        let assigned_sequences = self
            .sequences
            .lock_or_recover()
            .values()
            .flatten()
            .copied()
            .collect::<BTreeSet<_>>();
        let empty_roots = document
            .sequence_track_index
            .lock_or_recover()
            .iter()
            .filter(|(key, _)| assigned_sequences.contains(key))
            .filter_map(|(_, index)| timeline.tracks.get(*index).map(|track| track.id.clone()))
            .collect::<BTreeSet<_>>();
        timeline.tracks.retain(|track| {
            timeline.clips.iter().any(|clip| clip.track_id == track.id)
                || empty_roots.contains(&track.id)
        });
        Ok(timeline)
    }
}
