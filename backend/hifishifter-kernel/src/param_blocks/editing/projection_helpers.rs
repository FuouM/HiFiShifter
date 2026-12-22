//! Projection lookups shared by split and resize.

use crate::param_blocks::projection::{
    normalize_loop_span, project_span, source_at_projected_frame, ClipProjection,
};
use crate::param_blocks::types::{
    BlockLabel, ParamBlockEditSet, ProjectedMember, ProjectedParamBlock, TakeSpan,
};
use crate::state::TimelineState;

pub(super) fn span_from_projected_member(member: &ProjectedMember) -> TakeSpan {
    TakeSpan {
        clip_id: member.clip_id.clone(),
        take_id: member.take_id.clone(),
        cycle: member.cycle,
        source_start_sec: member.source_start_sec,
        source_end_sec: member.source_end_sec,
        syllable_id: member.syllable_id.clone(),
        label: member.label.unwrap_or(BlockLabel::Manual),
    }
}

pub(super) fn member_projection<'a>(
    timeline: &'a TimelineState,
    member: &ProjectedMember,
) -> Result<(&'a crate::state::Clip, ClipProjection), String> {
    let clip = timeline
        .clips
        .iter()
        .find(|clip| clip.id == member.clip_id)
        .ok_or_else(|| "Invalid: member clip missing".to_string())?;
    let take = clip
        .take(&member.take_id)
        .ok_or_else(|| "Invalid: member take missing".to_string())?;
    Ok((clip, ClipProjection::from_clip_take(clip, take)))
}

pub(super) fn source_at_member_frame(
    timeline: &TimelineState,
    member: &ProjectedMember,
    frame: u32,
    frame_period_ms: f64,
) -> Result<f64, String> {
    let (_, projection) = member_projection(timeline, member)?;
    source_at_projected_frame(&projection, frame, member.cycle, frame_period_ms)
        .ok_or_else(|| "Invalid: source at frame".to_string())
}

pub(super) fn member_is_reversed(timeline: &TimelineState, member: &ProjectedMember) -> bool {
    if (member.frame_source_start_sec - member.frame_source_end_sec).abs() > 1e-12 {
        return member.frame_source_start_sec > member.frame_source_end_sec;
    }
    member_projection(timeline, member)
        .map(|(_, projection)| projection.reversed)
        .unwrap_or(false)
}

pub(super) fn min_source_width(
    timeline: &TimelineState,
    member: &ProjectedMember,
    frame_period_ms: f64,
) -> f64 {
    let rate = member_projection(timeline, member)
        .map(|(_, projection)| projection.effective_rate)
        .unwrap_or(1.0)
        .max(1e-9);
    frame_period_ms.max(0.1) / 1000.0 * rate
}

pub(super) fn order_spans_by_projection(
    timeline: &TimelineState,
    spans: Vec<TakeSpan>,
    frame_period_ms: f64,
) -> Vec<TakeSpan> {
    let mut ranked: Vec<(u32, TakeSpan)> = spans
        .into_iter()
        .map(|span| {
            let rank = timeline
                .clips
                .iter()
                .find(|clip| clip.id == span.clip_id)
                .and_then(|clip| clip.take(&span.take_id).map(|take| (clip, take)))
                .map(|(clip, take)| {
                    let projection = ClipProjection::from_clip_take(clip, take);
                    project_span(&projection, &span, frame_period_ms)
                        .into_iter()
                        .find(|interval| interval.cycle == span.cycle)
                        .map(|interval| interval.start_frame)
                        .unwrap_or(u32::MAX)
                })
                .unwrap_or(u32::MAX);
            (rank, span)
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, span)| span).collect()
}

pub(super) fn normalize_spans_for_projection(
    timeline: &TimelineState,
    span: &TakeSpan,
) -> Vec<TakeSpan> {
    let Some(clip) = timeline.clips.iter().find(|clip| clip.id == span.clip_id) else {
        return vec![span.clone()];
    };
    let Some(take) = clip.take(&span.take_id) else {
        return vec![span.clone()];
    };
    normalize_loop_span(&ClipProjection::from_clip_take(clip, take), span)
}

pub(super) fn find_projected_block(
    timeline: &TimelineState,
    edits: &ParamBlockEditSet,
    block_id: &str,
    frame_period_ms: f64,
) -> Result<ProjectedParamBlock, String> {
    if let Some(user) = edits.blocks.iter().find(|block| block.id == block_id) {
        if let Some(projected) = crate::param_blocks::compose::project_single_user_block(
            timeline,
            user,
            frame_period_ms,
        )? {
            return Ok(projected);
        }
    }
    let roots: std::collections::BTreeSet<&str> = timeline
        .tracks
        .iter()
        .map(|track| track.id.as_str())
        .collect();
    for root in roots {
        if let Ok(view) = crate::param_blocks::compose::compose_param_block_view(
            timeline,
            root,
            edits,
            frame_period_ms,
        ) {
            if let Some(block) = view.blocks.into_iter().find(|block| block.id == block_id) {
                return Ok(block);
            }
        }
    }
    Err("Invalid: block not found".into())
}
