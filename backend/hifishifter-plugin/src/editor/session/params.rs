//! Parameter-block editing commands of `EditorSession`: param block writes, GAME range restore,
//! checkpoints and restore of the parameter authority step (the commit transaction and authority
//! semantics are in `docs/param-blocks.md`; the undo-panel operation names
//! (`checkpoint_authority_step_as`) are registered here).

use super::*;
use hifishifter_plugin_core::sync;
/// Shorten a 64-hex blake3 digest for logs (16 hex chars = 64 bits answer "are they equal").
fn short_hash(hash: &str) -> &str {
    &hash[..hash.len().min(16)]
}

impl EditorSession {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::editor) fn set_param_block_edits(
        &self,
        root: &str,
        expected: u64,
        blocks: Vec<hifishifter_kernel::param_blocks::UserParamBlock>,
        checkpoint: bool,
        patches: Vec<hifishifter_kernel::param_blocks::ParamBlockCurvePatch>,
        expected_curve: Option<u64>,
        expected_geometry: Option<u64>,
        expected_signature: Option<&str>,
    ) -> Result<Value, String> {
        let current: hifishifter_kernel::param_blocks::ParamBlockEditSet = {
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clone();
            let native = root.strip_prefix(&self.namespace).unwrap_or(root);
            if let Some(document) = self.document() {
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
            }
        };
        let next = current.replace(expected, blocks)?;
        hifishifter_kernel::param_blocks::validate_curve_patches(&patches)?;
        let checkpoint = checkpoint && (next.blocks != current.blocks || !patches.is_empty());
        let _curve_revision = if let Some(document) = self.document() {
            let native = root.strip_prefix(&self.namespace).unwrap_or(root);
            document.commit_param_block_edits(
                native,
                expected,
                next.blocks.clone(),
                &patches,
                expected_curve,
                expected_geometry,
                expected_signature,
                || {
                    if checkpoint {
                        self.checkpoint_authority_step();
                    }
                },
            )?
        } else {
            let mut timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            if !patches.is_empty()
                && expected_curve != Some(self.generation.load(Ordering::Acquire))
            {
                return Err("Conflict: parameter curve changed".into());
            }
            let candidate =
                hifishifter_kernel::param_blocks::apply_curve_patches(&timeline, root, &patches)?;
            if checkpoint {
                self.checkpoint_timeline(&timeline, HistoryOp::ParamBlockEdit);
            }
            *timeline = candidate;
            if !patches.is_empty() {
                self.mark_dirty();
            }
            self.generation.load(Ordering::Acquire)
        };
        {
            let mut timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline);
            timeline.ensure_params_for_root(root);
            timeline
                .params_by_root_track
                .get_mut(root)
                .unwrap()
                .param_block_edits = next.clone();
        }
        if patches.is_empty() {
            self.mark_metadata_dirty();
        } else {
            if self.document().is_some() {
                self.refresh_display_from_document();
                self.mark_dirty();
            }
            self.request_render();
            self.notify_timeline();
        }
        self.note_authority_step();
        self.emit_history_state();
        let view = self.param_block_view_payload(root)?;
        self.emit(
            "param_block_view_updated",
            json!({"rootTrackId":root,"view":view}),
        );
        Ok(view)
    }

    pub(in crate::editor) fn restore_game_param_block_ranges(
        &self,
        root: &str,
        ranges: &[(u32, u32)],
        checkpoint: bool,
    ) -> Result<Value, String> {
        let (current, timeline) = {
            let timeline = self
                .timeline
                .lock_or_recover_ranked(sync::LockRank::Timeline)
                .clone();
            let native = root.strip_prefix(&self.namespace).unwrap_or(root);
            let current = if let Some(document) = self.document() {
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
            (current, timeline)
        };
        let next = hifishifter_kernel::param_blocks::editing::restore_game_block_ranges(
            &timeline,
            root,
            &current,
            ranges,
            timeline.frame_period_ms(),
        )?;
        self.set_param_block_edits(
            root,
            current.revision,
            next.blocks,
            checkpoint,
            Vec::new(),
            None,
            None,
            None,
        )
    }

    /// Undo point before a parameter write: record the pre-write snapshot and start a gesture.
    /// `ParamHistory` (`param_history` on the document) is the single history book. The operation
    /// name is fixed `param_curve`; use `checkpoint_authority_step_as` for a named operation.
    pub(in crate::editor) fn checkpoint_authority_step(&self) {
        self.checkpoint_authority_step_as(HistoryOp::ParamCurve.key());
    }

    /// Undo point with an operation name. Inside a group (`begin_undo_group`) a write only
    /// updates that gesture's snapshot; without a group an autocommit gesture starts here.
    pub(in crate::editor) fn checkpoint_authority_step_as(&self, op: &str) {
        self.checkpoint_authority_step_with_source(
            op,
            hifishifter_kernel::state::HistorySource::Human,
            None,
        );
    }

    /// Like checkpoint_authority_step_as but records who produced the
    /// local-history step (Agent edits can then be safely undone by MCP).
    pub(in crate::editor) fn checkpoint_authority_step_with_source(
        &self,
        op: &str,
        source: hifishifter_kernel::state::HistorySource,
        detail_label: Option<String>,
    ) {
        if self.gesture_open() {
            return;
        }
        let Some(document) = self.document() else {
            return;
        };
        let Some(authority) = document.snapshot_edit_state() else {
            return;
        };
        let local_position = if self.host_history_enabled() {
            None
        } else {
            self.local_authority_checkpoint_with_source(op, &authority, source, detail_label)
        };
        document
            .param_history
            .lock_or_recover()
            .begin_gesture(op, authority, local_position, true);
    }

    /// Push a checkpoint in the local history (no host undo stack) for a gesture and record the
    /// before/after snapshots.
    fn local_authority_checkpoint(
        &self,
        op: &str,
        authority: &Arc<crate::state_channel::EditState>,
    ) -> Option<usize> {
        self.local_authority_checkpoint_with_source(
            op,
            authority,
            hifishifter_kernel::state::HistorySource::Human,
            None,
        )
    }

    fn local_authority_checkpoint_with_source(
        &self,
        op: &str,
        authority: &Arc<crate::state_channel::EditState>,
        source: hifishifter_kernel::state::HistorySource,
        detail_label: Option<String>,
    ) -> Option<usize> {
        let document = self.document()?;
        let timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone();
        let mut history = self.history.lock_or_recover();
        let previous = history.position;
        let evicted = history::checkpoint_with_source(
            &mut history,
            &timeline,
            op.to_string(),
            source,
            detail_label,
            || None,
        );
        let next = history.position;
        drop(history);
        let mut steps = document.param_history.lock_or_recover();
        if evicted > 0 {
            steps.shift_local_keys(evicted);
        }
        steps.set_local_snapshot(previous, authority.clone());
        steps.set_local_snapshot(next, authority.clone());
        steps.prune_local_snapshots(hifishifter_kernel::state::model::MAX_UNDO_HISTORY + 1);
        Some(next)
    }

    /// Open an explicit undo group (`begin_undo_group`). A repeated begin is out of order, not
    /// nesting: the frontend must pass the parent lease; the backend must not silently reuse the
    /// previous group (it would merge two gestures into one undo point).
    pub(in crate::editor) fn begin_undo_group(&self, label: &str) -> Result<(), String> {
        let mut gesture = self.gesture.lock_or_recover();
        if gesture.is_some() {
            return Err("nested gesture group while one is open".into());
        }
        *gesture = Some(label.to_owned());
        drop(gesture);
        // Any group may contain parameter writes, so every group starts a gesture; a group with
        // no writes is dropped at end (an empty gesture produces no Step / host entry).
        let Some(document) = self.document() else {
            return Ok(());
        };
        let Some(authority) = document.snapshot_edit_state() else {
            return Ok(());
        };
        let local_position = if self.host_history_enabled() {
            None
        } else {
            self.local_authority_checkpoint(label, &authority)
        };
        document.param_history.lock_or_recover().begin_gesture(
            label,
            authority,
            local_position,
            false,
        );
        Ok(())
    }

    /// Close the explicit undo group (`end_undo_group`); an idempotent no-op without a group.
    pub(in crate::editor) fn end_undo_group(&self) {
        if self.gesture.lock_or_recover().take().is_some() {
            if let Some(document) = self.document() {
                document.param_history.lock_or_recover().end_gesture();
            }
        }
    }

    /// Whether the current local history position is the landing of a parameter gesture
    /// (LocalHistory hosts use it to restore only control data without writing host geometry).
    pub(in crate::editor) fn history_position_is_param(&self, position: usize) -> bool {
        self.document().is_some_and(|document| {
            document
                .param_history
                .lock_or_recover()
                .is_local_param_position(position)
        })
    }

    pub(in crate::editor) fn restore_authority_step(&self, target: usize) -> Option<bool> {
        let document = self.document()?;
        let snapshot = document
            .param_history
            .lock_or_recover()
            .local_snapshot(target)?;
        let authority = snapshot.authority.clone();
        let blocks = snapshot.param_block_edits.clone();
        let hash_before = authority.content_hash();
        match document.replace_authority_with_edits(authority, Some(blocks)) {
            Ok(curve_changed) => {
                let hash_after = document
                    .edits
                    .lock_or_recover_ranked(sync::LockRank::Edits)
                    .authority
                    .content_hash();
                log::info!(
                    "[undo] verify target={target} hash_before={} hash_after={} equal={} curve_changed={curve_changed}",
                    short_hash(&hash_before),
                    short_hash(&hash_after),
                    hash_before == hash_after,
                );
                self.refresh_display_from_document();
                if curve_changed {
                    self.request_render();
                } else {
                    self.mark_metadata_dirty();
                }
                let layouts = document
                    .edits
                    .lock_or_recover_ranked(sync::LockRank::Edits)
                    .param_block_edits
                    .clone();
                for root in layouts.keys() {
                    if let Ok(view) =
                        self.param_block_view_payload(&format!("{}{root}", self.namespace))
                    {
                        self.emit(
                            "param_block_view_updated",
                            json!({"rootTrackId":format!("{}{root}",self.namespace),"view":view}),
                        );
                    }
                }
                Some(curve_changed)
            }
            Err(error) => {
                log::warn!("[ara] parameter history restore failed: {error}");
                None
            }
        }
    }
}
