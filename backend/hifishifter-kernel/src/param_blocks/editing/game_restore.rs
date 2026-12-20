//! Restoring GAME analysis blocks into the edit set.

use super::place::place_user_block;
use super::shared::{active_take, new_id, subtract_interval, EPS, MAX_LOOP_CYCLES};
use crate::param_blocks::projection::{
    normalize_loop_span, project_span, source_at_projected_frame, ClipProjection,
};
use crate::param_blocks::types::{
    BlockGeometry, BlockLabel, ParamBlockEditSet, RootSpan, TakeSpan, UserParamBlock,
};
use crate::state::TimelineState;

fn keep_take_members_outside_range(
    timeline: &TimelineState,
    members: &[TakeSpan],
    start_frame: u32,
    end_frame: u32,
    frame_period_ms: f64,
) -> Vec<TakeSpan> {
    let mut out = Vec::new();
    for member in members {
        let Some(clip) = timeline.clips.iter().find(|clip| clip.id == member.clip_id) else {
            continue;
        };
        let Some(take) = clip.take(&member.take_id) else {
            continue;
        };
        let projection = ClipProjection::from_clip_take(clip, take);
        for interval in project_span(&projection, member, frame_period_ms) {
            if interval.cycle != member.cycle {
                continue;
            }
            let mut pieces: Vec<(u32, u32)> = Vec::new();
            if interval.start_frame < start_frame {
                pieces.push((
                    interval.start_frame,
                    interval.end_frame_exclusive.min(start_frame),
                ));
            }
            if interval.end_frame_exclusive > end_frame {
                pieces.push((
                    interval.start_frame.max(end_frame),
                    interval.end_frame_exclusive,
                ));
            }
            for (a, b) in pieces {
                if b <= a {
                    continue;
                }
                let Some(source_a) =
                    source_at_projected_frame(&projection, a, member.cycle, frame_period_ms)
                else {
                    continue;
                };
                let Some(source_b) =
                    source_at_projected_frame(&projection, b, member.cycle, frame_period_ms)
                else {
                    continue;
                };
                let span = TakeSpan {
                    clip_id: member.clip_id.clone(),
                    take_id: member.take_id.clone(),
                    cycle: member.cycle,
                    source_start_sec: source_a.min(source_b),
                    source_end_sec: source_a.max(source_b),
                    syllable_id: member.syllable_id.clone(),
                    label: member.label,
                };
                out.extend(normalize_loop_span(&projection, &span));
            }
        }
    }
    out
}

pub fn restore_game_blocks(
    timeline: &TimelineState,
    root_track_id: &str,
    edits: &ParamBlockEditSet,
    start_frame: u32,
    end_frame: u32,
    frame_period_ms: f64,
) -> Result<ParamBlockEditSet, String> {
    let mut next = edits.clone();
    let mut kept_blocks = Vec::new();
    for block in &next.blocks {
        match &block.geometry {
            BlockGeometry::Root { span } => {
                let start_sec = start_frame as f64 * frame_period_ms.max(0.1) / 1000.0;
                let end_sec = end_frame as f64 * frame_period_ms.max(0.1) / 1000.0;
                for (index, (a, b)) in
                    subtract_interval(span.start_sec, span.end_sec, start_sec, end_sec)
                        .into_iter()
                        .enumerate()
                {
                    if b <= a + EPS {
                        continue;
                    }
                    let mut part = block.clone();
                    if index > 0 {
                        part.id = new_id(
                            "ublock",
                            &format!("restore-piece:{}:{a:.9}:{b:.9}", block.id),
                        );
                    }
                    part.geometry = BlockGeometry::Root {
                        span: RootSpan {
                            start_sec: a,
                            end_sec: b,
                        },
                    };
                    kept_blocks.push(part);
                }
            }
            BlockGeometry::Take { members } => {
                let kept = keep_take_members_outside_range(
                    timeline,
                    members,
                    start_frame,
                    end_frame,
                    frame_period_ms,
                );
                if kept.is_empty() {
                    continue;
                }
                let mut part = block.clone();
                part.geometry = BlockGeometry::Take { members: kept };
                kept_blocks.push(part);
            }
            BlockGeometry::Group { children } => {
                let mut kept_children = Vec::new();
                let start_sec = start_frame as f64 * frame_period_ms.max(0.1) / 1000.0;
                let end_sec = end_frame as f64 * frame_period_ms.max(0.1) / 1000.0;
                for child in children {
                    match &child.geometry {
                        BlockGeometry::Take { members } => {
                            let kept = keep_take_members_outside_range(
                                timeline,
                                members,
                                start_frame,
                                end_frame,
                                frame_period_ms,
                            );
                            if !kept.is_empty() {
                                let mut part = child.clone();
                                part.geometry = BlockGeometry::Take { members: kept };
                                kept_children.push(part);
                            }
                        }
                        BlockGeometry::Root { span } => {
                            for (index, (a, b)) in
                                subtract_interval(span.start_sec, span.end_sec, start_sec, end_sec)
                                    .into_iter()
                                    .enumerate()
                            {
                                if b <= a + EPS {
                                    continue;
                                }
                                let mut part = child.clone();
                                if index > 0 {
                                    part.id = new_id(
                                        "ublock",
                                        &format!("restore-group:{}:{a:.9}:{b:.9}", child.id),
                                    );
                                }
                                part.geometry = BlockGeometry::Root {
                                    span: RootSpan {
                                        start_sec: a,
                                        end_sec: b,
                                    },
                                };
                                kept_children.push(part);
                            }
                        }
                        BlockGeometry::Group { .. } => {}
                    }
                }
                if kept_children.is_empty() {
                    continue;
                }
                if kept_children.len() == 1 {
                    let mut child = kept_children.remove(0);
                    if block.value.is_some() {
                        child.value = block.value;
                    }
                    kept_blocks.push(child);
                } else {
                    let mut part = block.clone();
                    part.geometry = BlockGeometry::Group {
                        children: kept_children,
                    };
                    kept_blocks.push(part);
                }
            }
        }
    }
    next.blocks = kept_blocks;
    for clip in &timeline.clips {
        if timeline.resolve_root_track_id(&clip.track_id).as_deref() != Some(root_track_id) {
            continue;
        }
        let take = active_take(clip);
        let Some(baseline) = take.game_block_baseline.as_ref() else {
            continue;
        };
        let projection = ClipProjection::from_clip_take(clip, &take);
        let max_cycles = if projection.loop_enabled {
            projection
                .loop_cycle_sec
                .map(|cycle| {
                    ((clip.length_sec.max(0.0)
                        / (cycle / projection.effective_rate.max(1e-9)).max(1e-9))
                    .ceil() as u32)
                        .saturating_add(2)
                        .min(MAX_LOOP_CYCLES)
                })
                .unwrap_or(1)
        } else {
            1
        };
        for (index, span) in baseline.source_spans_sec.iter().enumerate() {
            for cycle in 0..max_cycles {
                let candidate = TakeSpan {
                    clip_id: clip.id.clone(),
                    take_id: take.id.clone(),
                    cycle,
                    source_start_sec: span.start_sec,
                    source_end_sec: span.end_sec,
                    syllable_id: Some(format!("game:{index}:{}", span.start_sec)),
                    label: BlockLabel::GameBaseline,
                };
                for interval in project_span(&projection, &candidate, frame_period_ms) {
                    if interval.cycle != cycle {
                        continue;
                    }
                    let a = interval.start_frame.max(start_frame);
                    let b = interval.end_frame_exclusive.min(end_frame);
                    if b <= a {
                        continue;
                    }
                    let Some(source_a) =
                        source_at_projected_frame(&projection, a, cycle, frame_period_ms)
                    else {
                        continue;
                    };
                    let Some(source_b) =
                        source_at_projected_frame(&projection, b, cycle, frame_period_ms)
                    else {
                        continue;
                    };
                    let member = TakeSpan {
                        clip_id: clip.id.clone(),
                        take_id: take.id.clone(),
                        cycle,
                        source_start_sec: source_a.min(source_b),
                        source_end_sec: source_a.max(source_b),
                        syllable_id: Some(format!("game:{index}:{}:{cycle}", span.start_sec)),
                        label: BlockLabel::GameBaseline,
                    };
                    let target = UserParamBlock {
                        id: new_id(
                            "ublock",
                            &format!(
                                "restore:{}:{}:{}:{}:{}:{}",
                                clip.id, index, span.start_sec, cycle, a, b
                            ),
                        ),
                        geometry: BlockGeometry::Take {
                            members: vec![member.clone()],
                        },
                        deleted: false,
                        manual: false,
                        value: None,
                        transition_out_sec: None,
                        created_seq: next.next_seq(),
                        base_cover: Some(crate::param_blocks::types::BaseCover {
                            spans: vec![member],
                            full: false,
                        }),
                    };
                    next = place_user_block(&next, target)?;
                }
            }
        }
    }
    next.revision = edits.revision.saturating_add(1);
    next.validate()?;
    Ok(next)
}

/// Multi-range restore: each range runs one GAME baseline restore independently; everything
/// between stays untouched.
pub fn restore_game_block_ranges(
    timeline: &TimelineState,
    root_track_id: &str,
    edits: &ParamBlockEditSet,
    ranges: &[(u32, u32)],
    frame_period_ms: f64,
) -> Result<ParamBlockEditSet, String> {
    let mut next = edits.clone();
    for (start_frame, end_frame) in ranges {
        if end_frame <= start_frame {
            continue;
        }
        next = restore_game_blocks(
            timeline,
            root_track_id,
            &next,
            *start_frame,
            *end_frame,
            frame_period_ms,
        )?;
    }
    Ok(next)
}
