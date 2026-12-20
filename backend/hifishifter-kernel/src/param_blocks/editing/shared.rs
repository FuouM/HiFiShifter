//! Shared constants and id/interval helpers of the edit primitives.

use crate::param_blocks::types::{ParamBlockEditSet, TakeSpan};
use crate::state::ClipTake;

pub(super) const EPS: f64 = 1e-9;

pub(super) const MAX_LOOP_CYCLES: u32 = 20_000;

pub(super) fn new_id(prefix: &str, identity: &str) -> String {
    format!("{prefix}:{}", blake3::hash(identity.as_bytes()).to_hex())
}

pub(super) fn next_seq(edits: &ParamBlockEditSet) -> u64 {
    edits.next_seq()
}

pub(super) fn subtract_interval(
    start: f64,
    end: f64,
    cut_start: f64,
    cut_end: f64,
) -> Vec<(f64, f64)> {
    if cut_end <= start + EPS || cut_start >= end - EPS {
        return vec![(start, end)];
    }
    let mut out = Vec::new();
    if start < cut_start {
        out.push((start, cut_start));
    }
    if end > cut_end {
        out.push((cut_end, end));
    }
    out
}

pub(super) fn active_take(clip: &crate::state::Clip) -> ClipTake {
    if clip.takes.is_empty() {
        ClipTake::from_clip(clip)
    } else {
        clip.active_take().clone()
    }
}

pub(super) fn same_member(left: &TakeSpan, right: &TakeSpan) -> bool {
    left.clip_id == right.clip_id
        && left.take_id == right.take_id
        && left.cycle == right.cycle
        && (left.source_start_sec - right.source_start_sec).abs() <= 1e-7
        && (left.source_end_sec - right.source_end_sec).abs() <= 1e-7
}

pub(super) fn same_member_set(left: &[TakeSpan], right: &[TakeSpan]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .all(|member| right.iter().any(|other| same_member(member, other)))
}
