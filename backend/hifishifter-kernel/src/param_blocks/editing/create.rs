//! Creating blocks from a timeline range; transitions.

use super::place::{ensure_editable_user_block, place_user_block};
use super::shared::{active_take, new_id, next_seq, EPS, MAX_LOOP_CYCLES};
use crate::param_blocks::projection::{
    normalize_loop_span, source_at_projected_frame, ClipProjection,
};
use crate::param_blocks::types::{
    BlockGeometry, BlockLabel, ParamBlockEditSet, ProjectedParamBlock, RootSpan, TakeSpan,
    UserParamBlock,
};
use crate::state::TimelineState;

fn source_spans_for_timeline_range(
    clip: &crate::state::Clip,
    start_frame: u32,
    end_frame: u32,
    frame_period_ms: f64,
) -> Vec<TakeSpan> {
    let take = active_take(clip);
    let projection = ClipProjection::from_clip_take(clip, &take);
    let rate = projection.effective_rate.max(1e-9);
    let max_cycles = if projection.loop_enabled {
        projection
            .loop_cycle_sec
            .map(|cycle| {
                ((clip.length_sec.max(0.0) / (cycle / rate).max(1e-9)).ceil() as u32)
                    .saturating_add(2)
                    .min(MAX_LOOP_CYCLES)
            })
            .unwrap_or(1)
    } else {
        1
    };
    let mut out = Vec::new();
    for cycle in 0..max_cycles {
        let cycle_timeline = if projection.loop_enabled {
            projection.loop_cycle_sec.unwrap_or(0.0) / rate
        } else {
            clip.length_sec.max(0.0)
        };
        let cycle_start = projection.to_frame(
            clip.start_sec + cycle as f64 * cycle_timeline,
            frame_period_ms,
        );
        let cycle_end = projection.to_frame(
            clip.start_sec + (cycle as f64 + 1.0) * cycle_timeline,
            frame_period_ms,
        );
        let a = start_frame
            .max(cycle_start)
            .max(projection.to_frame(clip.start_sec, frame_period_ms));
        let b = end_frame
            .min(cycle_end)
            .min(projection.to_frame(clip.start_sec + clip.length_sec, frame_period_ms));
        if b <= a {
            continue;
        }
        /*
         * When a whole period is covered, the source domain is [anchor, media] + [0, anchor];
         * computing only source_at(a/b) gives [anchor, media] and misses the wrapped tail.
         */
        if projection.loop_enabled && !projection.reversed && a <= cycle_start && b >= cycle_end {
            let anchor = projection.source_window_start_sec;
            let media = projection
                .media_duration_sec
                .unwrap_or(anchor + cycle_timeline * rate);
            if media > anchor + EPS {
                out.push(TakeSpan {
                    clip_id: clip.id.clone(),
                    take_id: take.id.clone(),
                    cycle,
                    source_start_sec: anchor,
                    source_end_sec: media,
                    syllable_id: None,
                    label: BlockLabel::Manual,
                });
            }
            if anchor > EPS {
                out.push(TakeSpan {
                    clip_id: clip.id.clone(),
                    take_id: take.id.clone(),
                    cycle,
                    source_start_sec: 0.0,
                    source_end_sec: anchor,
                    syllable_id: None,
                    label: BlockLabel::Manual,
                });
            }
            continue;
        }
        let Some(source_a) = source_at_projected_frame(&projection, a, cycle, frame_period_ms)
        else {
            continue;
        };
        let Some(source_b) = source_at_projected_frame(&projection, b, cycle, frame_period_ms)
        else {
            continue;
        };
        /*
         * Forward, source_a > source_b means the interval wraps past the media end; it must be
         * split into [source_a, media] + [0, source_b], or it is read as one giant span 0..media.
         */
        if projection.loop_enabled && !projection.reversed && source_a > source_b + EPS {
            let media = projection
                .media_duration_sec
                .unwrap_or(projection.source_window_start_sec + cycle_timeline * rate);
            if media > source_a + EPS {
                out.push(TakeSpan {
                    clip_id: clip.id.clone(),
                    take_id: take.id.clone(),
                    cycle,
                    source_start_sec: source_a,
                    source_end_sec: media,
                    syllable_id: None,
                    label: BlockLabel::Manual,
                });
            }
            if source_b > EPS {
                out.push(TakeSpan {
                    clip_id: clip.id.clone(),
                    take_id: take.id.clone(),
                    cycle,
                    source_start_sec: 0.0,
                    source_end_sec: source_b,
                    syllable_id: None,
                    label: BlockLabel::Manual,
                });
            }
            continue;
        }
        let mut lo = source_a.min(source_b);
        let mut hi = source_a.max(source_b);
        if let Some(media) = projection.media_duration_sec {
            lo = lo.max(0.0);
            hi = hi.min(media);
        }
        if hi <= lo + EPS {
            continue;
        }
        let span = TakeSpan {
            clip_id: clip.id.clone(),
            take_id: take.id.clone(),
            cycle,
            source_start_sec: lo,
            source_end_sec: hi,
            syllable_id: None,
            label: BlockLabel::Manual,
        };
        out.extend(normalize_loop_span(&projection, &span));
    }
    out
}

pub fn create_block(
    timeline: &TimelineState,
    root_track_id: &str,
    edits: &ParamBlockEditSet,
    start_frame: u32,
    end_frame: u32,
    value: Option<f64>,
    frame_period_ms: f64,
) -> Result<ParamBlockEditSet, String> {
    create_block_with_id(
        timeline,
        root_track_id,
        edits,
        start_frame,
        end_frame,
        value,
        frame_period_ms,
        None,
    )
}

/// Creation entry with a caller-supplied id: UI preview / selection / hand-off must hit the same
/// actual block id.
pub fn create_block_with_id(
    timeline: &TimelineState,
    root_track_id: &str,
    edits: &ParamBlockEditSet,
    start_frame: u32,
    end_frame: u32,
    value: Option<f64>,
    frame_period_ms: f64,
    block_id: Option<&str>,
) -> Result<ParamBlockEditSet, String> {
    if end_frame <= start_frame {
        return Err("Invalid: created block too short".into());
    }
    let start_sec = start_frame as f64 * frame_period_ms.max(0.1) / 1000.0;
    let end_sec = end_frame as f64 * frame_period_ms.max(0.1) / 1000.0;
    let mut members = Vec::new();
    for clip in &timeline.clips {
        if timeline.resolve_root_track_id(&clip.track_id).as_deref() != Some(root_track_id) {
            continue;
        }
        if clip.start_sec + clip.length_sec <= start_sec || clip.start_sec >= end_sec {
            continue;
        }
        members.extend(source_spans_for_timeline_range(
            clip,
            start_frame,
            end_frame,
            frame_period_ms,
        ));
    }
    let geometry = if members.is_empty() {
        BlockGeometry::Root {
            span: RootSpan { start_sec, end_sec },
        }
    } else {
        BlockGeometry::Take { members }
    };
    let target = UserParamBlock {
        id: block_id.map(str::to_owned).unwrap_or_else(|| {
            new_id(
                "ublock",
                &format!("create:{start_frame}:{end_frame}:{}", next_seq(edits)),
            )
        }),
        geometry,
        deleted: false,
        manual: true,
        value,
        transition_out_sec: None,
        created_seq: next_seq(edits),
        base_cover: None,
    };
    place_user_block(edits, target)
}

pub fn set_transition(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    block: &ProjectedParamBlock,
    width_sec: f64,
    frame_period_ms: f64,
) -> Result<ParamBlockEditSet, String> {
    let (mut next, user) = ensure_editable_user_block(timeline, edits, block, frame_period_ms)?;
    let Some(target) = next.blocks.iter_mut().find(|item| item.id == user.id) else {
        return Err("Invalid: transition target not found".into());
    };
    target.transition_out_sec = Some(width_sec.max(0.0));
    next.revision = edits.revision.saturating_add(1);
    next.validate()?;
    Ok(next)
}
