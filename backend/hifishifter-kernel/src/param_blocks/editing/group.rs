//! Grouping and ungrouping of top-level blocks.

use super::place::ensure_editable_user_block;
use super::shared::new_id;
use crate::param_blocks::types::{
    BlockGeometry, ParamBlockEditSet, ProjectedParamBlock, UserParamBlock,
};
use crate::state::TimelineState;

fn projected_blocks_overlap(selected: &[ProjectedParamBlock]) -> bool {
    let mut intervals: Vec<(u32, u32)> = selected
        .iter()
        .map(|block| (block.start_frame, block.end_frame_exclusive))
        .collect();
    intervals.sort_unstable();
    intervals.windows(2).any(|pair| pair[1].0 < pair[0].1)
}

pub(super) fn first_projected_frame(
    timeline: &TimelineState,
    block: &UserParamBlock,
    frame_period_ms: f64,
) -> u32 {
    crate::param_blocks::compose::project_single_user_block(timeline, block, frame_period_ms)
        .ok()
        .flatten()
        .map(|projected| projected.start_frame)
        .unwrap_or(u32::MAX)
}

/// Top-level replacement: deletes the given ids and inserts replacements verbatim; for group
/// edits only. It cannot use `place_user_block`: a Group has no trimmable members, so old top-level
/// blocks must be removed explicitly or the group and the blocks it contains would coexist.
pub(super) fn replace_top_level_blocks(
    edits: &ParamBlockEditSet,
    remove_ids: &std::collections::BTreeSet<String>,
    replacements: Vec<UserParamBlock>,
) -> Result<ParamBlockEditSet, String> {
    let mut next = edits.clone();
    next.blocks
        .retain(|block| !remove_ids.contains(block.id.as_str()));
    next.blocks.extend(replacements);
    next.blocks.sort_by(|a, b| {
        a.created_seq
            .cmp(&b.created_seq)
            .then_with(|| a.id.cmp(&b.id))
    });
    next.revision = edits.revision.saturating_add(1);
    next.validate()?;
    Ok(next)
}

pub fn group_blocks(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    selected: &[ProjectedParamBlock],
    frame_period_ms: f64,
) -> Result<ParamBlockEditSet, String> {
    if selected.len() < 2 {
        return Err("Invalid: group needs two blocks".into());
    }
    if projected_blocks_overlap(selected) {
        return Err("Invalid: group blocks overlap".into());
    }
    /*
     * A multi-run logical block shows up as several ProjectedParamBlocks in one selection.
     * Collapse them by logical id before materializing, or each run materializes separately
     * and the parent's leftover members leak into the group as sibling blocks.
     */
    let mut by_logical: std::collections::BTreeMap<String, ProjectedParamBlock> =
        std::collections::BTreeMap::new();
    for block in selected {
        let id = block
            .user_block_id
            .clone()
            .unwrap_or_else(|| block.id.clone());
        match by_logical.get_mut(&id) {
            Some(existing) => {
                existing.start_frame = existing.start_frame.min(block.start_frame);
                existing.end_frame_exclusive =
                    existing.end_frame_exclusive.max(block.end_frame_exclusive);
                existing.members.extend(block.members.iter().cloned());
            }
            None => {
                let mut copy = block.clone();
                copy.id = id.clone();
                copy.user_block_id = Some(id.clone());
                by_logical.insert(id, copy);
            }
        }
    }
    let mut ordered: Vec<ProjectedParamBlock> = by_logical.into_values().collect();
    ordered.sort_by_key(|block| block.start_frame);
    if ordered.len() < 2 {
        return Err("Invalid: group needs two blocks".into());
    }

    let mut working = edits.clone();
    let mut ensured_ids = std::collections::BTreeSet::new();
    let mut children: Vec<UserParamBlock> = Vec::new();
    for block in &ordered {
        let (next, user) = ensure_editable_user_block(timeline, &working, block, frame_period_ms)?;
        working = next;
        ensured_ids.insert(user.id.clone());
        if user.is_group() {
            for child in user.flatten_children() {
                if !children.iter().any(|existing| existing.id == child.id) {
                    children.push(child.clone());
                }
            }
        } else if !children.iter().any(|existing| existing.id == user.id) {
            children.push(user);
        }
    }
    if children.len() < 2 {
        return Err("Invalid: blocks are already grouped".into());
    }
    children.sort_by_key(|child| first_projected_frame(timeline, child, frame_period_ms));

    let has_root = children
        .iter()
        .any(|block| matches!(block.geometry, BlockGeometry::Root { .. }));
    let has_take = children.iter().any(UserParamBlock::is_take);
    if has_root && has_take {
        return Err("Invalid: cannot group root and take blocks together".into());
    }
    if children.iter().any(UserParamBlock::is_group) {
        return Err("Invalid: nested group".into());
    }

    let values: Vec<Option<f64>> = children.iter().map(|block| block.value).collect();
    let value = values
        .first()
        .copied()
        .flatten()
        .filter(|first| values.iter().all(|value| *value == Some(*first)));
    let manual = children.iter().any(|block| block.manual);
    let transition_out_sec = children.last().and_then(|block| block.transition_out_sec);
    let target = UserParamBlock {
        id: new_id("ublock", &format!("group:{}", ordered[0].id)),
        geometry: BlockGeometry::Group { children },
        deleted: false,
        manual,
        value,
        transition_out_sec,
        created_seq: working.next_seq(),
        base_cover: None,
    };
    working = replace_top_level_blocks(&working, &ensured_ids, vec![target])?;
    Ok(working)
}

pub fn ungroup_user_block(
    edits: &ParamBlockEditSet,
    block_id: &str,
) -> Result<ParamBlockEditSet, String> {
    let block = edits
        .blocks
        .iter()
        .find(|item| item.id == block_id)
        .ok_or_else(|| "Invalid: block not found".to_string())?;
    let children = block
        .children()
        .ok_or_else(|| "Invalid: block is not grouped".to_string())?
        .to_vec();
    if children.len() < 2 {
        return Err("Invalid: grouped block has no members".into());
    }
    let mut remove = std::collections::BTreeSet::new();
    remove.insert(block_id.to_owned());
    replace_top_level_blocks(edits, &remove, children)
}
