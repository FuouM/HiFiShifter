//! Builds base blocks from Take source-domain analysis.
//!
//! Reads only the Take's `syllable_analysis` / `game_block_baseline` / `midi_note_data` and
//! projects them through the active Take and Clip geometry; `compose` consumes `BaseBlock`; no
//! state is written. An audio Clip without analysis must never get a fake "whole clip as one
//! block".

use super::projection::{
    project_span_part, split_loop_span_parts, ClipProjection, ProjectedInterval,
};
use super::types::{BlockLabel, TakeKey, TakeSpan};
use crate::state::{Clip, ClipTake, TimelineState};
use std::cmp::Ordering;

#[derive(Clone, Debug)]
pub struct BaseBlock {
    pub id: String,
    pub span: TakeSpan,
    pub z_order: u32,
    pub projected: Vec<ProjectedInterval>,
    pub rate: f64,
    pub projection: ClipProjection,
    /// Source note of the analyzed span (read-only view truth).
    pub note: Option<f32>,
    /// Stable full-source note-event identity.
    pub event_id: Option<String>,
}

fn stable_id(take: &ClipTake, clip: &Clip, span: &TakeSpan) -> String {
    let identity = format!(
        "{}|{}|{}|{:08}|{:08}|{:?}",
        take.id,
        clip.id,
        span.cycle,
        (span.source_start_sec * 1000.0).round() as i64,
        (span.source_end_sec * 1000.0).round() as i64,
        span.label
    );
    format!("base:{}", blake3::hash(identity.as_bytes()).to_hex())
}

/// Parameter-block hierarchy follows the timeline's visual order: start ascending, ties by id
/// code units.
pub(crate) fn clip_layer_order(a: &Clip, b: &Clip) -> Ordering {
    let delta = a.start_sec - b.start_sec;
    if delta.abs() > 1e-9 {
        return a.start_sec.total_cmp(&b.start_sec);
    }
    a.id.cmp(&b.id)
}

fn source_spans(take: &ClipTake) -> Option<(Vec<crate::note_blocks::NoteBlockSpan>, BlockLabel)> {
    let (spans, source) = crate::note_blocks::source_note_spans(take)?;
    let label = match source {
        crate::note_blocks::NoteBlockSource::Syllable => BlockLabel::Syllable,
        crate::note_blocks::NoteBlockSource::GameBaseline => BlockLabel::GameBaseline,
        crate::note_blocks::NoteBlockSource::MidiNote => BlockLabel::MidiNote,
    };
    Some((spans, label))
}

fn normalized_spans(
    mut spans: Vec<crate::note_blocks::NoteBlockSpan>,
) -> Vec<crate::note_blocks::NoteBlockSpan> {
    spans.retain(|span| {
        span.start_sec.is_finite() && span.end_sec.is_finite() && span.end_sec > span.start_sec
    });
    spans.sort_by(|a, b| {
        a.start_sec
            .total_cmp(&b.start_sec)
            .then(a.end_sec.total_cmp(&b.end_sec))
    });
    let mut out: Vec<crate::note_blocks::NoteBlockSpan> = Vec::new();
    for mut span in spans {
        if let Some(last) = out.last() {
            // Keep the earlier (left-cut) span; trim only the overlap from the
            // later one. Replacing the earlier span with a wider one drops the
            // very block whose visible part starts at the Clip edge.
            if span.start_sec < last.end_sec - 1e-9 {
                span.start_sec = last.end_sec;
            }
        }
        if span.end_sec > span.start_sec + 1e-9 {
            out.push(span);
        }
    }
    out
}

pub fn base_blocks_for_root(
    timeline: &TimelineState,
    root_track_id: &str,
    frame_period_ms: f64,
) -> Vec<BaseBlock> {
    let mut out = Vec::new();
    let mut clips: Vec<&Clip> = timeline
        .clips
        .iter()
        .filter(|clip| {
            timeline.resolve_root_track_id(&clip.track_id).as_deref() == Some(root_track_id)
        })
        .collect();
    clips.sort_by(|a, b| clip_layer_order(a, b));
    for (z_order, clip) in clips.into_iter().enumerate() {
        let take = if clip.takes.is_empty() {
            ClipTake::from_clip(clip)
        } else {
            clip.active_take().clone()
        };
        let Some((spans, label)) = source_spans(&take) else {
            continue;
        };
        let projection = ClipProjection::from_clip_take(clip, &take);
        /*
         * Filter by the audible source window first, then build blocks: blocks can only appear in
         * the source interval this Clip consumes. The old code projected all analysis spans per
         * Clip (O(clips x spans): 52 clips sharing a 332 s source meant 52 x thousands of
         * projections, each with a blake3 and a `ClipProjection` clone, freezing the parameter
         * block edit mode and growing memory). Spans are sorted by start (`normalized_spans`), so
         * two binary searches pick the contiguous run intersecting the window: cost is
         * proportional to the visible block count.
         */
        let window = projection.audible_source_window();
        let spans = normalized_spans(spans);
        let first = spans.partition_point(|span| span.end_sec <= window.0 + 1e-9);
        for (index, normalized) in spans.iter().enumerate().skip(first) {
            if normalized.start_sec >= window.1 - 1e-9 {
                break;
            }
            let (start_sec, end_sec) = (normalized.start_sec, normalized.end_sec);
            let identity = format!(
                "span:{}:{}:{:08}",
                take.id,
                index,
                (start_sec * 1000.0).round() as i64
            );
            let base_span = TakeSpan {
                clip_id: clip.id.clone(),
                take_id: take.id.clone(),
                cycle: 0,
                source_start_sec: start_sec,
                source_end_sec: end_sec,
                // Stable source-domain identity: still matched by overlap ratio when re-analysis
                // shifts boundaries slightly.
                syllable_id: Some(identity.clone()),
                label,
            };
            let parts = split_loop_span_parts(&projection, &base_span);
            let parts_len = parts.len();
            for (part_index, part) in parts.into_iter().enumerate() {
                let syllable_id = if parts_len > 1 {
                    Some(format!("{}:part{}", identity, part_index))
                } else {
                    Some(identity.clone())
                };
                for interval in project_span_part(&projection, &part, frame_period_ms) {
                    if interval.cycle < part.span.cycle {
                        continue;
                    }
                    let mut cycle_span = part.span.clone();
                    cycle_span.cycle = interval.cycle;
                    cycle_span.syllable_id = syllable_id.clone();
                    out.push(BaseBlock {
                        id: stable_id(&take, clip, &cycle_span),
                        span: cycle_span,
                        z_order: z_order as u32,
                        projected: vec![interval],
                        rate: projection.effective_rate,
                        projection: projection.clone(),
                        note: normalized.midi_note,
                        event_id: normalized.event_id.clone(),
                    });
                }
            }
        }
    }
    out
}

/// Whether any audio Clip of the current root group is still waiting for syllable analysis.
pub fn root_analysis_pending(timeline: &TimelineState, root_track_id: &str) -> bool {
    timeline.clips.iter().any(|clip| {
        if timeline.resolve_root_track_id(&clip.track_id).as_deref() != Some(root_track_id) {
            return false;
        }
        let take = if clip.takes.is_empty() {
            ClipTake::from_clip(clip)
        } else {
            clip.active_take().clone()
        };
        clip.source_path.is_some()
            && take
                .pitch_source_notes()
                .is_none_or(|notes| notes.is_empty())
            && take.syllable_analysis.as_ref().is_none_or(|analysis| {
                crate::pitch_analysis::analysis_window_status(
                    analysis.analyzed_window_sec,
                    ClipProjection::from_clip_take(clip, &take).audible_source_window(),
                    !analysis.source_spans_sec.is_empty(),
                ) != "current"
            })
    })
}

pub fn take_key_for_block(
    timeline: &TimelineState,
    clip_id: &str,
    take_id: &str,
) -> Option<TakeKey> {
    let clip = timeline.clips.iter().find(|clip| clip.id == clip_id)?;
    if clip.takes.iter().any(|take| take.id == take_id) {
        Some(TakeKey {
            clip_id: clip_id.to_owned(),
            take_id: take_id.to_owned(),
        })
    } else {
        None
    }
}
