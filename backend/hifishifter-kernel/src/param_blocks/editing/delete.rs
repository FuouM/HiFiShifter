//! Deleting and restoring blocks.

use super::place::{ensure_editable_user_block, place_user_block};
use super::tombstone::{make_tombstone, tombstone_matches};
use crate::param_blocks::types::{
    ParamBlockEditSet, ProjectedBlockKind, ProjectedParamBlock, UserParamBlock,
};
use crate::state::TimelineState;

fn augment_base_cover_for_delete(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    user: &UserParamBlock,
    frame_period_ms: f64,
) -> Option<crate::param_blocks::types::BaseCover> {
    let mut owned = user.base_cover.clone()?;
    let roots: std::collections::BTreeSet<String> = timeline
        .tracks
        .iter()
        .map(|track| track.id.clone())
        .collect();
    for root in roots {
        let Ok(view) = crate::param_blocks::compose::compose_param_block_view(
            timeline,
            &root,
            edits,
            frame_period_ms,
        ) else {
            continue;
        };
        let Some(target) = view.blocks.iter().find(|block| {
            block.id == user.id || block.user_block_id.as_deref() == Some(user.id.as_str())
        }) else {
            continue;
        };
        /*
         * The target hides the base blocks it covers: compose once more without it, or only
         * the base remainders outside the target would be visible.
         */
        let mut without_target = edits.clone();
        without_target.blocks.retain(|block| block.id != user.id);
        let Ok(base_view) = crate::param_blocks::compose::compose_param_block_view(
            timeline,
            &root,
            &without_target,
            frame_period_ms,
        ) else {
            continue;
        };
        for base in base_view.blocks.iter().filter(|block| {
            block.kind == ProjectedBlockKind::Base
                && block.start_frame < target.end_frame_exclusive
                && block.end_frame_exclusive > target.start_frame
        }) {
            let Some(cover) = base.base_cover.as_ref() else {
                continue;
            };
            for span in &cover.spans {
                let already_contained = owned.spans.iter().any(|existing| {
                    existing.clip_id == span.clip_id
                        && existing.take_id == span.take_id
                        && existing.cycle == span.cycle
                        && existing.source_start_sec <= span.source_start_sec + 1e-7
                        && existing.source_end_sec >= span.source_end_sec - 1e-7
                });
                if !already_contained {
                    owned.spans.push(span.clone());
                }
            }
        }
    }
    Some(owned)
}

#[derive(Clone, Debug)]
pub struct DeletedParamBlockSnapshot {
    pub block: UserParamBlock,
    /// Tombstones made for base-derived children on group delete; restore removes exactly these.
    pub child_tombstones: Vec<UserParamBlock>,
}

/// Deletes blocks; returns a source-exact reversible snapshot (materializes base/multi-run first).
pub fn delete_blocks(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    selected: &[ProjectedParamBlock],
    frame_period_ms: f64,
) -> Result<(ParamBlockEditSet, Vec<DeletedParamBlockSnapshot>), String> {
    let mut working = edits.clone();
    let mut snapshots = Vec::new();
    let mut removed = std::collections::BTreeSet::new();
    for block in selected {
        let (next, user) = ensure_editable_user_block(timeline, &working, block, frame_period_ms)?;
        working = next;
        if !removed.insert(user.id.clone()) {
            continue;
        }
        let owned = augment_base_cover_for_delete(timeline, &working, &user, frame_period_ms);
        working.blocks.retain(|candidate| candidate.id != user.id);
        let mut snapshot_block = user.clone();
        if owned.is_some() {
            snapshot_block.base_cover = owned;
        }
        let mut child_tombstones = Vec::new();
        for child in user.flatten_children() {
            if child.manual && child.base_cover.is_none() {
                continue;
            }
            if child.base_cover.as_ref().is_some_and(|cover| !cover.full) {
                continue;
            }
            if child.is_group() {
                continue;
            }
            for member in child.members() {
                if !child_tombstones
                    .iter()
                    .any(|tombstone: &UserParamBlock| tombstone_matches(tombstone, member))
                {
                    child_tombstones.push(make_tombstone(
                        child,
                        member,
                        working
                            .next_seq()
                            .saturating_add(child_tombstones.len() as u64),
                    ));
                }
            }
        }
        snapshots.push(DeletedParamBlockSnapshot {
            block: snapshot_block,
            child_tombstones,
        });
    }
    if snapshots.is_empty() {
        return Err("Invalid: block not found".into());
    }
    let mut tombstones = Vec::new();
    for snapshot in &snapshots {
        // A deleted pure manual block brings the base back: no base_cover, no tombstone needed.
        if snapshot.block.manual && snapshot.block.base_cover.is_none() {
            continue;
        }
        if snapshot
            .block
            .base_cover
            .as_ref()
            .is_some_and(|cover| !cover.full)
        {
            continue;
        }
        for member in snapshot.block.members() {
            if working
                .blocks
                .iter()
                .any(|candidate| tombstone_matches(candidate, member))
            {
                continue;
            }
            tombstones.push(make_tombstone(&snapshot.block, member, working.next_seq()));
        }
    }
    for tombstone in tombstones {
        working = place_user_block(&working, tombstone)?;
    }
    for snapshot in &snapshots {
        for tombstone in &snapshot.child_tombstones {
            if !working
                .blocks
                .iter()
                .any(|candidate| candidate.id == tombstone.id)
            {
                working = place_user_block(&working, tombstone.clone())?;
            }
        }
    }
    working.revision = edits.revision.saturating_add(1);
    working.validate()?;
    Ok((working, snapshots))
}

/// Restores deleted blocks; removes only tombstones exactly matching the snapshot members.
pub fn restore_deleted_blocks(
    edits: &ParamBlockEditSet,
    snapshots: &[DeletedParamBlockSnapshot],
) -> Result<ParamBlockEditSet, String> {
    if snapshots.is_empty() {
        return Err("Invalid: no deleted blocks".into());
    }
    let mut next = edits.clone();
    for snapshot in snapshots {
        let child_ids: std::collections::BTreeSet<&str> = snapshot
            .child_tombstones
            .iter()
            .map(|tombstone| tombstone.id.as_str())
            .collect();
        next.blocks.retain(|candidate| {
            !child_ids.contains(candidate.id.as_str())
                && !snapshot
                    .block
                    .members()
                    .iter()
                    .any(|member| tombstone_matches(candidate, member))
        });
        next = place_user_block(&next, snapshot.block.clone())?;
    }
    next.revision = edits.revision.saturating_add(1);
    next.validate()?;
    Ok(next)
}
