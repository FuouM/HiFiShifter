//! Resizing blocks by edge (leaf and group).

use super::delete::delete_blocks;
use super::group::{first_projected_frame, replace_top_level_blocks};
use super::place::{ensure_editable_user_block, place_user_block};
use super::projection_helpers::{
    find_projected_block, member_is_reversed, member_projection, min_source_width,
    normalize_spans_for_projection, order_spans_by_projection, source_at_member_frame,
    span_from_projected_member,
};
use super::split::{group_side, split_leaf_parts};
use super::tombstone::{make_tombstone, tombstone_matches};
use crate::param_blocks::projection::ClipProjection;
use crate::param_blocks::types::{BlockGeometry, ParamBlockEditSet, TakeSpan, UserParamBlock};
use crate::state::TimelineState;

fn resize_single_leaf(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    child: &UserParamBlock,
    edge: &str,
    target_frame: u32,
    frame_period_ms: f64,
) -> Result<Vec<UserParamBlock>, String> {
    let temp = ParamBlockEditSet {
        schema_version: 2,
        revision: edits.revision,
        blocks: vec![child.clone()],
    };
    let Some(projected) =
        crate::param_blocks::compose::project_single_user_block(timeline, child, frame_period_ms)?
    else {
        return Ok(Vec::new());
    };
    let resized = resize_block(
        timeline,
        &temp,
        &projected.id,
        edge,
        target_frame,
        frame_period_ms,
    )?;
    Ok(resized.blocks)
}

fn resize_group_block(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    group: &UserParamBlock,
    edge: &str,
    target_frame: u32,
    frame_period_ms: f64,
) -> Result<ParamBlockEditSet, String> {
    let mut children = group
        .flatten_children()
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    children.sort_by_key(|child| first_projected_frame(timeline, child, frame_period_ms));
    if children.is_empty() {
        return Err("Invalid: group has no children".into());
    }
    let Some(first_projected) = crate::param_blocks::compose::project_single_user_block(
        timeline,
        &children[0],
        frame_period_ms,
    )?
    else {
        return Err("Invalid: group child not projected".into());
    };
    let Some(last_projected) = crate::param_blocks::compose::project_single_user_block(
        timeline,
        children.last().unwrap(),
        frame_period_ms,
    )?
    else {
        return Err("Invalid: group child not projected".into());
    };
    if edge == "right" && target_frame <= first_projected.start_frame.saturating_add(1) {
        let group_projected = crate::param_blocks::compose::project_single_user_block(
            timeline,
            group,
            frame_period_ms,
        )?
        .ok_or_else(|| "Invalid: block not found".to_string())?;
        return Ok(delete_blocks(timeline, edits, &[group_projected], frame_period_ms)?.0);
    }
    if edge == "left" && target_frame >= last_projected.end_frame_exclusive.saturating_sub(1) {
        let group_projected = crate::param_blocks::compose::project_single_user_block(
            timeline,
            group,
            frame_period_ms,
        )?
        .ok_or_else(|| "Invalid: block not found".to_string())?;
        return Ok(delete_blocks(timeline, edits, &[group_projected], frame_period_ms)?.0);
    }

    let mut kept: Vec<UserParamBlock> = Vec::new();
    if edge == "right" {
        for child in &children {
            let Some(projected) = crate::param_blocks::compose::project_single_user_block(
                timeline,
                child,
                frame_period_ms,
            )?
            else {
                continue;
            };
            if projected.end_frame_exclusive <= target_frame {
                kept.push(child.clone());
            } else if projected.start_frame >= target_frame {
                break;
            } else {
                let (left_part, _) = split_leaf_parts(
                    timeline,
                    edits,
                    child,
                    &projected,
                    target_frame,
                    frame_period_ms,
                )?;
                kept.push(left_part);
                break;
            }
        }
        if kept.is_empty() {
            let group_projected = crate::param_blocks::compose::project_single_user_block(
                timeline,
                group,
                frame_period_ms,
            )?
            .ok_or_else(|| "Invalid: block not found".to_string())?;
            return Ok(delete_blocks(timeline, edits, &[group_projected], frame_period_ms)?.0);
        }
        if target_frame >= last_projected.end_frame_exclusive
            && kept.last().is_some_and(|child| {
                crate::param_blocks::compose::project_single_user_block(
                    timeline,
                    child,
                    frame_period_ms,
                )
                .ok()
                .flatten()
                .is_some_and(|projected| projected.end_frame_exclusive < target_frame)
            })
        {
            let last = kept.pop().unwrap();
            let mut resized = resize_single_leaf(
                timeline,
                edits,
                &last,
                "right",
                target_frame,
                frame_period_ms,
            )?;
            kept.append(&mut resized);
        }
    } else {
        for child in children.iter().rev() {
            let Some(projected) = crate::param_blocks::compose::project_single_user_block(
                timeline,
                child,
                frame_period_ms,
            )?
            else {
                continue;
            };
            if projected.start_frame >= target_frame {
                kept.push(child.clone());
            } else if projected.end_frame_exclusive <= target_frame {
                break;
            } else {
                let (_, right_part) = split_leaf_parts(
                    timeline,
                    edits,
                    child,
                    &projected,
                    target_frame,
                    frame_period_ms,
                )?;
                kept.push(right_part);
                break;
            }
        }
        kept.reverse();
        if kept.is_empty() {
            let group_projected = crate::param_blocks::compose::project_single_user_block(
                timeline,
                group,
                frame_period_ms,
            )?
            .ok_or_else(|| "Invalid: block not found".to_string())?;
            return Ok(delete_blocks(timeline, edits, &[group_projected], frame_period_ms)?.0);
        }
        if target_frame <= first_projected.start_frame
            && kept.first().is_some_and(|child| {
                crate::param_blocks::compose::project_single_user_block(
                    timeline,
                    child,
                    frame_period_ms,
                )
                .ok()
                .flatten()
                .is_some_and(|projected| projected.start_frame > target_frame)
            })
        {
            let first = kept.remove(0);
            let mut resized = resize_single_leaf(
                timeline,
                edits,
                &first,
                "left",
                target_frame,
                frame_period_ms,
            )?;
            resized.append(&mut kept);
            kept = resized;
        }
    }

    let mut remove = std::collections::BTreeSet::new();
    remove.insert(group.id.clone());
    if kept.is_empty() {
        return replace_top_level_blocks(edits, &remove, Vec::new());
    }
    let kept_ids: std::collections::BTreeSet<String> =
        kept.iter().map(|child| child.id.clone()).collect();
    let mut tombstones: Vec<UserParamBlock> = Vec::new();
    for child in &children {
        if kept_ids.contains(&child.id) {
            continue;
        }
        if child.manual && child.base_cover.is_none() {
            continue;
        }
        if !child.is_take() {
            continue;
        }
        for member in child.members() {
            if !tombstones
                .iter()
                .any(|tombstone| tombstone_matches(tombstone, member))
            {
                tombstones.push(make_tombstone(
                    child,
                    member,
                    edits.next_seq().saturating_add(tombstones.len() as u64),
                ));
            }
        }
    }
    let side = group_side(
        timeline,
        group,
        kept,
        &format!("resize:{}", group.id),
        frame_period_ms,
        edits.next_seq(),
    );
    let mut replacements = vec![side];
    replacements.extend(tombstones);
    replace_top_level_blocks(edits, &remove, replacements)
}

fn edge_clip_bounds(
    clip: &crate::state::Clip,
    projection: &ClipProjection,
    cycle: u32,
    frame_period_ms: f64,
) -> (u32, u32) {
    let clip_start = projection.to_frame(clip.start_sec, frame_period_ms);
    let clip_end = projection.to_frame(clip.start_sec + clip.length_sec, frame_period_ms);
    if projection.loop_enabled {
        if let Some(cycle_sec) = projection.loop_cycle_sec {
            let cycle_timeline = cycle_sec / projection.effective_rate.max(1e-9);
            let cycle_start = projection.to_frame(
                projection.project_start_sec + cycle as f64 * cycle_timeline,
                frame_period_ms,
            );
            let cycle_end = projection.to_frame(
                projection.project_start_sec + (cycle as f64 + 1.0) * cycle_timeline,
                frame_period_ms,
            );
            return (clip_start.max(cycle_start), clip_end.min(cycle_end));
        }
    }
    (clip_start, clip_end)
}

pub fn resize_block(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    block_id: &str,
    edge: &str,
    target_frame: u32,
    frame_period_ms: f64,
) -> Result<ParamBlockEditSet, String> {
    let projected = find_projected_block(timeline, edits, block_id, frame_period_ms)?;
    let (working, block) =
        ensure_editable_user_block(timeline, edits, &projected, frame_period_ms)?;
    if let BlockGeometry::Group { .. } = &block.geometry {
        return resize_group_block(
            timeline,
            &working,
            &block,
            edge,
            target_frame,
            frame_period_ms,
        );
    }
    let mut next = block.clone();
    match &mut next.geometry {
        BlockGeometry::Root { span } => {
            let sec = target_frame as f64 * frame_period_ms.max(0.1) / 1000.0;
            if edge == "left" {
                span.start_sec = sec.max(0.0);
            } else {
                span.end_sec = sec.max(span.start_sec + frame_period_ms.max(0.1) / 1000.0);
            }
            if span.end_sec <= span.start_sec {
                return Err("Invalid: resized block too short".into());
            }
            return place_user_block(&working, next);
        }
        BlockGeometry::Take { .. } => {}
        // Groups go to resize_group_block above; one here is a new variant: error, no panic.
        BlockGeometry::Group { .. } => {
            return Err("Invalid: group block must use the group resize path".into());
        }
    }
    let members = projected.members.clone();
    if members.is_empty() {
        return Err("Invalid: block has no members".into());
    }
    let edge_member = if edge == "left" {
        members.first().unwrap()
    } else {
        members.last().unwrap()
    };
    let (clip, projection) = member_projection(timeline, edge_member)?;
    let (min_frame, max_frame) =
        edge_clip_bounds(clip, &projection, edge_member.cycle, frame_period_ms);
    let mut target = target_frame;
    let mut next_members: Vec<TakeSpan> = members.iter().map(span_from_projected_member).collect();
    if edge == "right" {
        if target <= projected.start_frame + 1 {
            return Err("Invalid: resized block too short".into());
        }
        if target > max_frame {
            target = max_frame;
        }
        if target >= projected.end_frame_exclusive {
            let last = members.last().unwrap();
            let source = source_at_member_frame(timeline, last, target, frame_period_ms)?;
            let reversed = member_is_reversed(timeline, last);
            let width = min_source_width(timeline, last, frame_period_ms);
            let span = next_members.last_mut().unwrap();
            if reversed {
                if source >= span.source_end_sec - width {
                    return Err("Invalid: resized block too short".into());
                }
                span.source_start_sec = source;
            } else {
                if source <= span.source_start_sec + width {
                    return Err("Invalid: resized block too short".into());
                }
                span.source_end_sec = source;
            }
        } else if let Some(index) = members
            .iter()
            .position(|member| member.start_frame < target && target < member.end_frame_exclusive)
        {
            let hit = &members[index];
            let source = source_at_member_frame(timeline, hit, target, frame_period_ms)?;
            let reversed = member_is_reversed(timeline, hit);
            let width = min_source_width(timeline, hit, frame_period_ms);
            let span = &mut next_members[index];
            if reversed {
                if source <= span.source_start_sec + width {
                    next_members.truncate(index);
                } else {
                    span.source_start_sec = source;
                    next_members.truncate(index + 1);
                }
            } else if source >= span.source_end_sec - width {
                next_members.truncate(index);
            } else {
                span.source_end_sec = source;
                next_members.truncate(index + 1);
            }
        } else {
            let kept: Vec<usize> = members
                .iter()
                .enumerate()
                .filter(|(_, member)| member.end_frame_exclusive <= target)
                .map(|(index, _)| index)
                .collect();
            if kept.is_empty() {
                return Err("Invalid: resized block too short".into());
            }
            next_members = kept
                .iter()
                .map(|index| span_from_projected_member(&members[*index]))
                .collect();
            let last_index = *kept.last().unwrap();
            let last = &members[last_index];
            if last.end_frame_exclusive < target {
                let source = source_at_member_frame(timeline, last, target, frame_period_ms)?;
                let reversed = member_is_reversed(timeline, last);
                let width = min_source_width(timeline, last, frame_period_ms);
                let span = next_members.last_mut().unwrap();
                let can_extend = if reversed {
                    source < span.source_start_sec - width
                } else {
                    source > span.source_end_sec + width
                };
                if can_extend {
                    if reversed {
                        span.source_start_sec = source;
                    } else {
                        span.source_end_sec = source;
                    }
                }
            }
        }
    } else {
        if target >= projected.end_frame_exclusive.saturating_sub(1) {
            return Err("Invalid: resized block too short".into());
        }
        if target < min_frame {
            target = min_frame;
        }
        if target <= projected.start_frame {
            let first = members.first().unwrap();
            let source = source_at_member_frame(timeline, first, target, frame_period_ms)?;
            let reversed = member_is_reversed(timeline, first);
            let width = min_source_width(timeline, first, frame_period_ms);
            let span = next_members.first_mut().unwrap();
            if reversed {
                if source <= span.source_start_sec + width {
                    return Err("Invalid: resized block too short".into());
                }
                span.source_end_sec = source;
            } else {
                if source >= span.source_end_sec - width {
                    return Err("Invalid: resized block too short".into());
                }
                span.source_start_sec = source;
            }
        } else if let Some(index) = members
            .iter()
            .position(|member| member.start_frame < target && target < member.end_frame_exclusive)
        {
            let hit = &members[index];
            let source = source_at_member_frame(timeline, hit, target, frame_period_ms)?;
            let reversed = member_is_reversed(timeline, hit);
            let width = min_source_width(timeline, hit, frame_period_ms);
            let span = &mut next_members[index];
            if reversed {
                if source >= span.source_end_sec - width {
                    next_members.drain(..=index);
                } else {
                    span.source_end_sec = source;
                    next_members.drain(..index);
                }
            } else if source <= span.source_start_sec + width {
                next_members.drain(..=index);
            } else {
                span.source_start_sec = source;
                next_members.drain(..index);
            }
        } else {
            let kept: Vec<usize> = members
                .iter()
                .enumerate()
                .filter(|(_, member)| member.start_frame >= target)
                .map(|(index, _)| index)
                .collect();
            if kept.is_empty() {
                return Err("Invalid: resized block too short".into());
            }
            next_members = kept
                .iter()
                .map(|index| span_from_projected_member(&members[*index]))
                .collect();
            let first_index = kept[0];
            let first = &members[first_index];
            if first.start_frame > target {
                let source = source_at_member_frame(timeline, first, target, frame_period_ms)?;
                let reversed = member_is_reversed(timeline, first);
                let width = min_source_width(timeline, first, frame_period_ms);
                let span = next_members.first_mut().unwrap();
                let can_extend = if reversed {
                    source > span.source_end_sec + width
                } else {
                    source < span.source_start_sec - width
                };
                if can_extend {
                    if reversed {
                        span.source_end_sec = source;
                    } else {
                        span.source_start_sec = source;
                    }
                }
            }
        }
    }
    let expanded: Vec<TakeSpan> = next_members
        .iter()
        .flat_map(|span| normalize_spans_for_projection(timeline, span))
        .collect();
    let ordered = order_spans_by_projection(timeline, expanded, frame_period_ms);
    if ordered.is_empty() {
        return Err("Invalid: resized block too short".into());
    }
    next.geometry = BlockGeometry::Take { members: ordered };
    place_user_block(&working, next)
}
