//! Placement and trimming of user blocks; materializing projected fragments.

use super::shared::{new_id, next_seq, same_member_set, subtract_interval, EPS};
use crate::param_blocks::types::{
    BlockGeometry, BlockLabel, ParamBlockEditSet, ProjectedBlockKind, ProjectedParamBlock,
    RootSpan, TakeSpan, UserParamBlock,
};
use crate::state::TimelineState;

fn root_piece_id(block: &UserParamBlock, index: usize, start: f64, end: f64) -> String {
    if index == 0 {
        block.id.clone()
    } else {
        new_id(
            "ublock",
            &format!("root-piece:{}:{start:.9}:{end:.9}", block.id),
        )
    }
}

/// Covers old user blocks with target; partially covered blocks keep their uncovered members.
fn trim_block_against(existing: &UserParamBlock, target: &UserParamBlock) -> Vec<UserParamBlock> {
    if let BlockGeometry::Group { children } = &target.geometry {
        let mut out = vec![existing.clone()];
        for child in children {
            out = out
                .into_iter()
                .flat_map(|block| trim_block_against(&block, child))
                .collect();
            if out.is_empty() {
                break;
            }
        }
        return out;
    }
    if let BlockGeometry::Group { children } = &existing.geometry {
        let mut out = Vec::new();
        for child in children {
            out.extend(trim_block_against(child, target));
        }
        if out.is_empty() {
            return Vec::new();
        }
        if out.len() == 1 {
            return out;
        }
        let mut group = existing.clone();
        group.geometry = BlockGeometry::Group { children: out };
        return vec![group];
    }
    match (&existing.geometry, &target.geometry) {
        (BlockGeometry::Take { members }, BlockGeometry::Take { members: cuts }) => {
            let mut kept = Vec::new();
            for member in members {
                let mut pieces = vec![(member.source_start_sec, member.source_end_sec)];
                for cut in cuts {
                    if cut.clip_id != member.clip_id
                        || cut.take_id != member.take_id
                        || cut.cycle != member.cycle
                    {
                        continue;
                    }
                    let mut next = Vec::new();
                    for (start, end) in pieces {
                        next.extend(subtract_interval(
                            start,
                            end,
                            cut.source_start_sec,
                            cut.source_end_sec,
                        ));
                    }
                    pieces = next;
                }
                for (start, end) in pieces {
                    if end > start + EPS {
                        let mut part = member.clone();
                        part.source_start_sec = start;
                        part.source_end_sec = end;
                        kept.push(part);
                    }
                }
            }
            if kept.is_empty() {
                return Vec::new();
            }
            let mut next = existing.clone();
            next.geometry = BlockGeometry::Take { members: kept };
            vec![next]
        }
        (BlockGeometry::Root { span }, BlockGeometry::Root { span: cut }) => {
            let mut out = Vec::new();
            for (index, (start, end)) in
                subtract_interval(span.start_sec, span.end_sec, cut.start_sec, cut.end_sec)
                    .into_iter()
                    .enumerate()
            {
                if end <= start + EPS {
                    continue;
                }
                let mut next = existing.clone();
                next.id = root_piece_id(existing, index, start, end);
                next.geometry = BlockGeometry::Root {
                    span: RootSpan {
                        start_sec: start,
                        end_sec: end,
                    },
                };
                out.push(next);
            }
            out
        }
        _ => vec![existing.clone()],
    }
}

pub fn place_user_block(
    edits: &ParamBlockEditSet,
    target: UserParamBlock,
) -> Result<ParamBlockEditSet, String> {
    let mut blocks: Vec<UserParamBlock> = Vec::new();
    for block in &edits.blocks {
        if block.id == target.id {
            continue;
        }
        // Tombstones only suppress base and do not take part in trimming visible user blocks.
        if block.deleted || target.deleted {
            blocks.push(block.clone());
            continue;
        }
        blocks.extend(trim_block_against(block, &target));
    }
    blocks.push(target);
    let mut next = edits.clone();
    next.blocks = blocks;
    next.revision = edits.revision.saturating_add(1);
    next.validate()?;
    Ok(next)
}

fn projected_members_to_spans(
    _timeline: &TimelineState,
    block: &ProjectedParamBlock,
    _frame_period_ms: f64,
) -> Result<Vec<TakeSpan>, String> {
    if block.members.is_empty() {
        return Err("Invalid: block has no source".into());
    }
    let mut out = Vec::new();
    for member in &block.members {
        let start = member.visible_source_start_sec;
        let end = member.visible_source_end_sec;
        if end <= start + EPS {
            continue;
        }
        let full = (start - member.source_start_sec).abs() <= 1e-7
            && (end - member.source_end_sec).abs() <= 1e-7;
        out.push(TakeSpan {
            clip_id: member.clip_id.clone(),
            take_id: member.take_id.clone(),
            cycle: member.cycle,
            source_start_sec: start,
            source_end_sec: end,
            // The fragment no longer owns the whole base block identity; keeping syllable_id would
            // let BaseCover.full wrongly hit other fragments of the same base block.
            syllable_id: if full {
                member.syllable_id.clone()
            } else {
                None
            },
            label: member.label.unwrap_or(BlockLabel::Manual),
        });
    }
    if out.is_empty() {
        return Err("Invalid: block has no source".into());
    }
    Ok(out)
}

fn materialize_projected_fragment(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    block: &ProjectedParamBlock,
    frame_period_ms: f64,
) -> Result<(ParamBlockEditSet, UserParamBlock), String> {
    let parent_id = block.user_block_id.as_deref().unwrap_or(block.id.as_str());
    let Some(parent) = edits
        .blocks
        .iter()
        .find(|candidate| candidate.id == parent_id)
        .cloned()
    else {
        return Err("Invalid: block not found".into());
    };
    if parent.is_group() {
        return Ok((edits.clone(), parent));
    }
    let fragment = projected_members_to_spans(timeline, block, frame_period_ms)?;
    if let BlockGeometry::Take { members } = &parent.geometry {
        if same_member_set(members, &fragment) {
            return Ok((edits.clone(), parent));
        }
    }

    let mut next = edits.clone();
    next.blocks.retain(|candidate| candidate.id != parent.id);
    next.revision = edits.revision.saturating_add(1);

    let mut remaining_members = Vec::new();
    if let BlockGeometry::Take { members } = &parent.geometry {
        for member in members {
            let mut pieces = vec![(member.source_start_sec, member.source_end_sec)];
            for cut in &fragment {
                if cut.clip_id != member.clip_id
                    || cut.take_id != member.take_id
                    || cut.cycle != member.cycle
                {
                    continue;
                }
                let mut split = Vec::new();
                for (start, end) in pieces {
                    split.extend(subtract_interval(
                        start,
                        end,
                        cut.source_start_sec,
                        cut.source_end_sec,
                    ));
                }
                pieces = split;
            }
            for (start, end) in pieces {
                if end > start + EPS {
                    let mut part = member.clone();
                    part.source_start_sec = start;
                    part.source_end_sec = end;
                    remaining_members.push(part);
                }
            }
        }
    }
    if !remaining_members.is_empty() {
        let mut sibling = parent.clone();
        sibling.geometry = BlockGeometry::Take {
            members: remaining_members,
        };
        next = place_user_block(&next, sibling)?;
    }

    let child_id = if block.id == parent.id || next.blocks.iter().any(|item| item.id == block.id) {
        new_id(
            "fragment",
            &format!(
                "{}:{}:{}",
                parent.id, block.start_frame, block.end_frame_exclusive
            ),
        )
    } else {
        block.id.clone()
    };
    let child = UserParamBlock {
        id: child_id,
        geometry: BlockGeometry::Take { members: fragment },
        deleted: false,
        manual: parent.manual,
        value: parent.value,
        transition_out_sec: parent.transition_out_sec,
        created_seq: next.next_seq(),
        base_cover: parent.base_cover.clone(),
    };
    let next = place_user_block(&next, child.clone())?;
    Ok((next, child))
}

/// Makes a projected block editable as a user block (materializes base / multi-run fragments).
pub fn ensure_editable_user_block(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    block: &ProjectedParamBlock,
    frame_period_ms: f64,
) -> Result<(ParamBlockEditSet, UserParamBlock), String> {
    if let Some(direct) = edits.blocks.iter().find(|item| item.id == block.id) {
        return Ok((edits.clone(), direct.clone()));
    }
    if block
        .user_block_id
        .as_deref()
        .is_some_and(|id| id != block.id)
    {
        return materialize_projected_fragment(timeline, edits, block, frame_period_ms);
    }
    let members = if block.kind == ProjectedBlockKind::Base {
        block
            .base_cover
            .as_ref()
            .map(|cover| cover.spans.clone())
            .unwrap_or_else(|| {
                projected_members_to_spans(timeline, block, frame_period_ms).unwrap_or_default()
            })
    } else {
        projected_members_to_spans(timeline, block, frame_period_ms)?
    };
    if members.is_empty() {
        return Err("Invalid: block has no source".into());
    }
    let target = UserParamBlock {
        id: block
            .user_block_id
            .clone()
            .unwrap_or_else(|| block.id.clone()),
        geometry: BlockGeometry::Take { members },
        deleted: false,
        manual: matches!(block.kind, ProjectedBlockKind::Manual),
        value: block.value,
        transition_out_sec: block
            .transition_frames
            .map(|frames| frames as f64 * frame_period_ms.max(0.1) / 1000.0),
        created_seq: next_seq(edits),
        base_cover: block.base_cover.clone(),
    };
    let next = place_user_block(edits, target.clone())?;
    Ok((next, target))
}
