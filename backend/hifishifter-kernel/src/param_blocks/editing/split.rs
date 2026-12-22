//! Splitting blocks (leaf and group) at a frame.

use super::group::{first_projected_frame, replace_top_level_blocks};
use super::place::{ensure_editable_user_block, place_user_block};
use super::projection_helpers::{
    find_projected_block, member_is_reversed, source_at_member_frame, span_from_projected_member,
};
use super::shared::{new_id, next_seq, EPS};
use crate::param_blocks::projection::{project_span, source_at_projected_frame, ClipProjection};
use crate::param_blocks::types::{
    BaseCover, BlockGeometry, ParamBlockEditSet, ProjectedParamBlock, RootSpan, TakeSpan,
    UserParamBlock,
};
use crate::state::TimelineState;

/// Splits baseCover at the split frame; a span crossing the cut becomes full:false on both sides.
fn split_base_cover(
    timeline: &TimelineState,
    cover: &Option<BaseCover>,
    frame: u32,
    frame_period_ms: f64,
) -> (Option<BaseCover>, Option<BaseCover>) {
    let Some(cover) = cover else {
        return (None, None);
    };
    let mut left_spans: Vec<TakeSpan> = Vec::new();
    let mut right_spans: Vec<TakeSpan> = Vec::new();
    let mut left_full = cover.full;
    let mut right_full = cover.full;
    for span in &cover.spans {
        let Some(clip) = timeline.clips.iter().find(|clip| clip.id == span.clip_id) else {
            left_spans.push(span.clone());
            right_spans.push(span.clone());
            left_full = false;
            right_full = false;
            continue;
        };
        let Some(take) = clip.take(&span.take_id) else {
            left_spans.push(span.clone());
            right_spans.push(span.clone());
            left_full = false;
            right_full = false;
            continue;
        };
        let projection = ClipProjection::from_clip_take(clip, take);
        let intervals = project_span(&projection, span, frame_period_ms);
        let mut crossing = None;
        let mut side: Option<&str> = None;
        for interval in intervals {
            if interval.start_frame < frame && frame < interval.end_frame_exclusive {
                crossing = Some(interval);
                break;
            }
            if interval.end_frame_exclusive <= frame {
                side = Some(if side == Some("right") {
                    "both"
                } else {
                    "left"
                });
            } else if interval.start_frame >= frame {
                side = Some(if side == Some("left") {
                    "both"
                } else {
                    "right"
                });
            }
        }
        if let Some(interval) = crossing {
            let a = source_at_projected_frame(
                &projection,
                interval.start_frame,
                interval.cycle,
                frame_period_ms,
            );
            let b = source_at_projected_frame(
                &projection,
                interval.end_frame_exclusive,
                interval.cycle,
                frame_period_ms,
            );
            let cut =
                source_at_projected_frame(&projection, frame, interval.cycle, frame_period_ms);
            if let (Some(a), Some(b), Some(cut)) = (a, b, cut) {
                let lo = a.min(b);
                let hi = a.max(b);
                let cut = cut.clamp(lo, hi);
                let mut left = span.clone();
                left.source_start_sec = lo;
                left.source_end_sec = cut;
                let mut right = span.clone();
                right.source_start_sec = cut;
                right.source_end_sec = hi;
                left_spans.push(left);
                right_spans.push(right);
                left_full = false;
                right_full = false;
                continue;
            }
        }
        match side {
            Some("left") => left_spans.push(span.clone()),
            Some("right") => right_spans.push(span.clone()),
            _ => {
                left_spans.push(span.clone());
                right_spans.push(span.clone());
                left_full = false;
                right_full = false;
            }
        }
    }
    (
        (!left_spans.is_empty()).then_some(BaseCover {
            spans: left_spans,
            full: left_full,
        }),
        (!right_spans.is_empty()).then_some(BaseCover {
            spans: right_spans,
            full: right_full,
        }),
    )
}

fn split_take_parts(
    timeline: &TimelineState,
    working: &ParamBlockEditSet,
    block: &UserParamBlock,
    projected: &ProjectedParamBlock,
    frame: u32,
    frame_period_ms: f64,
) -> Result<(UserParamBlock, UserParamBlock), String> {
    let members = &projected.members;
    if members.is_empty() {
        return Err("Invalid: block has no members".into());
    }
    let inside = members
        .iter()
        .position(|member| member.start_frame < frame && frame < member.end_frame_exclusive);
    let (left_members, right_members) = if let Some(index) = inside {
        let hit = &members[index];
        let left_frames = frame.saturating_sub(hit.start_frame);
        let right_frames = hit.end_frame_exclusive.saturating_sub(frame);
        if left_frames < 1 || right_frames < 1 || hit.end_frame_exclusive - hit.start_frame <= 1 {
            return Err("Invalid: split too close to edge".into());
        }
        let source = source_at_member_frame(timeline, hit, frame, frame_period_ms)?;
        let reversed = member_is_reversed(timeline, hit);
        let mut left_part = span_from_projected_member(hit);
        let mut right_part = span_from_projected_member(hit);
        if reversed {
            left_part.source_start_sec = source;
            left_part.source_end_sec = hit.source_end_sec;
            right_part.source_start_sec = hit.source_start_sec;
            right_part.source_end_sec = source;
        } else {
            left_part.source_start_sec = hit.source_start_sec;
            left_part.source_end_sec = source;
            right_part.source_start_sec = source;
            right_part.source_end_sec = hit.source_end_sec;
        }
        let mut left: Vec<TakeSpan> = members[..index]
            .iter()
            .map(span_from_projected_member)
            .collect();
        left.push(left_part);
        let mut right = vec![right_part];
        right.extend(members[index + 1..].iter().map(span_from_projected_member));
        (left, right)
    } else {
        let left: Vec<TakeSpan> = members
            .iter()
            .filter(|member| member.end_frame_exclusive <= frame)
            .map(span_from_projected_member)
            .collect();
        let right: Vec<TakeSpan> = members
            .iter()
            .filter(|member| member.start_frame >= frame)
            .map(span_from_projected_member)
            .collect();
        if left.is_empty() || right.is_empty() {
            return Err("Invalid: split at block edge".into());
        }
        (left, right)
    };
    let (left_cover, right_cover) =
        split_base_cover(timeline, &block.base_cover, frame, frame_period_ms);
    let left = UserParamBlock {
        id: new_id("ublock", &format!("split:{}:{frame}:left", block.id)),
        geometry: BlockGeometry::Take {
            members: left_members,
        },
        deleted: false,
        manual: block.manual,
        value: block.value,
        transition_out_sec: Some(0.0),
        created_seq: next_seq(working),
        base_cover: left_cover,
    };
    let right = UserParamBlock {
        id: new_id("ublock", &format!("split:{}:{frame}:right", block.id)),
        geometry: BlockGeometry::Take {
            members: right_members,
        },
        deleted: false,
        manual: block.manual,
        value: block.value,
        transition_out_sec: block.transition_out_sec,
        created_seq: next_seq(working).saturating_add(1),
        base_cover: right_cover,
    };
    Ok((left, right))
}

fn split_root_parts(
    working: &ParamBlockEditSet,
    block: &UserParamBlock,
    span: &RootSpan,
    frame: u32,
    frame_period_ms: f64,
) -> Result<(UserParamBlock, UserParamBlock), String> {
    let split_sec = frame as f64 * frame_period_ms.max(0.1) / 1000.0;
    if split_sec <= span.start_sec + EPS || split_sec >= span.end_sec - EPS {
        return Err("Invalid: split outside block".into());
    }
    let left = UserParamBlock {
        id: new_id("ublock", &format!("split:{}:{frame}:left", block.id)),
        geometry: BlockGeometry::Root {
            span: RootSpan {
                start_sec: span.start_sec,
                end_sec: split_sec,
            },
        },
        deleted: false,
        manual: block.manual,
        value: block.value,
        transition_out_sec: Some(0.0),
        created_seq: next_seq(working),
        base_cover: None,
    };
    let right = UserParamBlock {
        id: new_id("ublock", &format!("split:{}:{frame}:right", block.id)),
        geometry: BlockGeometry::Root {
            span: RootSpan {
                start_sec: split_sec,
                end_sec: span.end_sec,
            },
        },
        deleted: false,
        manual: block.manual,
        value: block.value,
        transition_out_sec: block.transition_out_sec,
        created_seq: next_seq(working).saturating_add(1),
        base_cover: None,
    };
    Ok((left, right))
}

pub(super) fn split_leaf_parts(
    timeline: &TimelineState,
    working: &ParamBlockEditSet,
    block: &UserParamBlock,
    projected: &ProjectedParamBlock,
    frame: u32,
    frame_period_ms: f64,
) -> Result<(UserParamBlock, UserParamBlock), String> {
    match &block.geometry {
        BlockGeometry::Root { span } => {
            split_root_parts(working, block, span, frame, frame_period_ms)
        }
        BlockGeometry::Take { .. } => {
            split_take_parts(timeline, working, block, projected, frame, frame_period_ms)
        }
        BlockGeometry::Group { .. } => Err("Invalid: nested group".into()),
    }
}

fn split_group_block(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    group: &UserParamBlock,
    frame: u32,
    frame_period_ms: f64,
) -> Result<ParamBlockEditSet, String> {
    let mut ordered = group
        .flatten_children()
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    ordered.sort_by_key(|child| first_projected_frame(timeline, child, frame_period_ms));
    let working = edits.clone();
    let mut left: Vec<UserParamBlock> = Vec::new();
    let mut right: Vec<UserParamBlock> = Vec::new();
    for child in ordered {
        let Some(projected) = crate::param_blocks::compose::project_logical_user_block(
            timeline,
            &child,
            frame_period_ms,
        )?
        else {
            continue;
        };
        if projected.end_frame_exclusive <= frame {
            left.push(child);
        } else if projected.start_frame >= frame {
            right.push(child);
        } else {
            let (left_part, right_part) = split_leaf_parts(
                timeline,
                &working,
                &child,
                &projected,
                frame,
                frame_period_ms,
            )?;
            left.push(left_part);
            right.push(right_part);
        }
    }
    if left.is_empty() || right.is_empty() {
        return Err("Invalid: split at block edge".into());
    }
    let mut remove = std::collections::BTreeSet::new();
    remove.insert(group.id.clone());
    let mut replacements = Vec::new();
    let first_seq = working.next_seq();
    replacements.push(group_side(
        timeline,
        group,
        left,
        &format!("split:{}:{frame}:left", group.id),
        frame_period_ms,
        first_seq,
    ));
    replacements.push(group_side(
        timeline,
        group,
        right,
        &format!("split:{}:{frame}:right", group.id),
        frame_period_ms,
        first_seq.saturating_add(1),
    ));
    replace_top_level_blocks(&working, &remove, replacements)
}

pub(super) fn group_side(
    timeline: &TimelineState,
    original: &UserParamBlock,
    mut children: Vec<UserParamBlock>,
    identity: &str,
    frame_period_ms: f64,
    created_seq: u64,
) -> UserParamBlock {
    children.sort_by_key(|child| first_projected_frame(timeline, child, frame_period_ms));
    if children.len() == 1 {
        let mut child = children.remove(0);
        if original.value.is_some() {
            child.value = original.value;
        }
        return child;
    }
    UserParamBlock {
        id: new_id("ublock", identity),
        geometry: BlockGeometry::Group { children },
        deleted: false,
        manual: original.manual,
        value: original.value,
        transition_out_sec: original.transition_out_sec,
        created_seq,
        base_cover: None,
    }
}

pub fn split_block(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    block_id: &str,
    frame: u32,
    frame_period_ms: f64,
) -> Result<ParamBlockEditSet, String> {
    let projected = find_projected_block(timeline, edits, block_id, frame_period_ms)?;
    if frame <= projected.start_frame || frame >= projected.end_frame_exclusive {
        return Err("Invalid: split outside block".into());
    }
    let (working, block) =
        ensure_editable_user_block(timeline, edits, &projected, frame_period_ms)?;
    if let BlockGeometry::Group { .. } = &block.geometry {
        return split_group_block(timeline, &working, &block, frame, frame_period_ms);
    }
    let projected =
        crate::param_blocks::compose::project_single_user_block(timeline, &block, frame_period_ms)?
            .ok_or_else(|| "Invalid: block not found".to_string())?;
    let (left, right) = split_leaf_parts(
        timeline,
        &working,
        &block,
        &projected,
        frame,
        frame_period_ms,
    )?;
    let next = place_user_block(&working, left)?;
    place_user_block(&next, right)
}
