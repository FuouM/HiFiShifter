//! Projects captured segments into a [`TimelineState`]: resolves overlaps, coalesces adjacent
//! pieces and builds clips.
//!
//! Design notes: docs/backend/hifishifter-capture/timeline.md

use crate::recorder::{ClosedReason, Segment, SegmentLoss, COVERAGE_SLOTS};
use crate::types::CaptureTape;
use hifishifter_kernel::state::TimelineState;
use serde_json::json;
use std::ops::Range;

/// The only track id on the Capture timeline (one mix stream; see the design notes).
pub const CAPTURE_TRACK_ID: &str = "capture-track";
/// Track display name.
pub const CAPTURE_TRACK_NAME: &str = "Capture";
/// Fade at the outer edge of every projected clip, in seconds (removes the click of a hard cut).
const CAPTURE_EDGE_FADE_SEC: f64 = 0.002;

/// Projection input: a take id and its segments (in recording order).
#[derive(Clone, Copy)]
pub struct ProjectionTake<'a> {
    pub id: u64,
    pub segments: &'a [Segment],
    /// Content fingerprint of this take (first 8 bytes of BLAKE3); `None` makes
    /// `build_tapes` compute it from the concatenated planes.
    pub content_fingerprint: Option<u64>,
}

/// A segment on a tape: borrowed from the input, or owned (composed by the projection).
pub enum TapeSegment<'a> {
    Borrowed(&'a Segment),
    // Boxed: `Segment` is about 288 bytes and most segments are borrowed.
    Owned(Box<Segment>),
}

impl std::ops::Deref for TapeSegment<'_> {
    type Target = Segment;

    fn deref(&self) -> &Segment {
        match self {
            Self::Borrowed(segment) => segment,
            Self::Owned(segment) => segment,
        }
    }
}

/// The tape of one take: its segments joined end to end in recording order.
///
/// Segments consumed by loop composition stay in the tape with `active = false`: removing them
/// would shift all later offsets.
pub struct Tape<'a> {
    /// Take number (a composed tape uses the largest take of its region as the PCM cache
    /// generation).
    pub take: u64,
    /// Sample rate of this tape (constant within a take: capture stops on a rate change).
    pub sample_rate: u32,
    /// Segments of this tape (those with NaN/Inf are already removed).
    segments: Vec<TapeSegment<'a>>,
    /// Start of each segment on the tape (frames), same order as `segments`.
    offsets: Vec<usize>,
    /// Recording order of each segment (globally monotonic); `resolve` sorts by it.
    orders: Vec<u64>,
    /// Whether the segment still produces a Piece (false = replaced by a composed segment).
    active: Vec<bool>,
    /// Total frames of the tape.
    frames: usize,
    /// Content identity of this tape (`sources_for` / the clip's `content_id`).
    source_key: String,
    /// `Some` = a loop-composed tape.
    loop_region: Option<(i64, i64)>,
    /// Content fingerprint of the tape PCM (first 8 bytes of BLAKE3).
    content_fingerprint: u64,
}

impl<'a> Tape<'a> {
    /// Total frames of the tape.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Content identity.
    pub fn source_key(&self) -> String {
        self.source_key.clone()
    }

    /// Whether any segment still produces a Piece.
    pub fn has_active(&self) -> bool {
        self.active.iter().any(|active| *active)
    }

    /// Whether this is a loop-composed tape.
    pub fn is_composite(&self) -> bool {
        self.loop_region.is_some()
    }

    /// Content fingerprint of this tape.
    pub fn content_fingerprint(&self) -> u64 {
        self.content_fingerprint
    }

    /// Stable id of the Piece at `offset` on this tape (see the design notes: `Tape::piece_id`).
    pub fn clip_id(&self, offset: usize) -> String {
        match self.loop_region {
            Some((start, _)) if offset == 0 => format!("capture-loop-clip-{start}"),
            Some((start, _)) => format!("capture-loop-clip-{start}-{offset}"),
            None => clip_id(self.take, offset),
        }
    }

    /// Splits `[offset, offset + frames)` of the tape into per-segment slices.
    ///
    /// Yields `(segment, start in segment, end in segment)` in tape order. Parts outside the
    /// tape are clipped; callers should always pass a window inside the tape.
    fn slices(
        &self,
        offset: usize,
        frames: usize,
    ) -> impl Iterator<Item = (&Segment, usize, usize)> + '_ {
        let end = offset.saturating_add(frames);
        self.segments
            .iter()
            .zip(&self.offsets)
            .filter_map(move |(segment, base)| {
                let base = *base;
                let segment: &Segment = segment;
                let lo = offset.max(base);
                let hi = end.min(base + segment.filled);
                (lo < hi).then_some((segment, lo - base, hi - base))
            })
    }

    /// Which frames of this tape window were really copied from host samples. Segments
    /// without coverage count as fully recorded (see the design notes: `Tape::covered_ranges`).
    fn covered_slices(
        &self,
        offset: usize,
        frames: usize,
    ) -> impl Iterator<Item = (&Segment, usize, usize, usize)> + '_ {
        let end = offset.saturating_add(frames);
        self.segments
            .iter()
            .zip(&self.offsets)
            .filter_map(move |(segment, base)| {
                let base = *base;
                let segment: &Segment = segment;
                let lo = offset.max(base);
                let hi = end.min(base + segment.filled);
                // `base` is passed out because `lo`/`hi` are in-segment indices; callers need the
                // absolute tape position (frames written so far is wrong when there are holes).
                (lo < hi).then_some((segment, base, lo - base, hi - base))
            })
            .flat_map(move |(segment, base, lo, hi)| {
                // Same definition as `covered_ranges`: only frames we really copied.
                let samples = segment_ranges(
                    &segment.coverage,
                    segment.coverage_len,
                    segment.coverage_overrun,
                    segment.filled,
                );
                samples
                    .into_iter()
                    .filter_map(move |range| {
                        let a = lo.max(range.start);
                        let b = hi.min(range.end);
                        (a < b).then_some((segment, base, a, b))
                    })
                    .collect::<Vec<_>>()
            })
    }

    /// Which tape frames were really copied from host samples (in-tape frames, ascending,
    /// non-overlapping). Empty = "all recorded" (the old semantics).
    pub fn covered_ranges(&self) -> Vec<Range<usize>> {
        let mut covered: Vec<Range<usize>> = Vec::new();
        for (segment, base) in self.segments.iter().zip(&self.offsets) {
            let segment: &Segment = segment;
            let limit = *base + segment.filled;
            let samples = segment_ranges(
                &segment.coverage,
                segment.coverage_len,
                segment.coverage_overrun,
                segment.filled,
            );
            for range in samples {
                let start = (*base + range.start).min(limit);
                let end = (*base + range.end).min(limit);
                if start < end {
                    push_merged(&mut covered, start..end);
                }
            }
        }
        covered
    }

    /// Whether this tape window is all zero in every channel (any non-zero channel means not
    /// silent).
    fn is_silent(&self, offset: usize, frames: usize) -> bool {
        self.slices(offset, frames).all(|(segment, lo, hi)| {
            segment
                .planes
                .iter()
                .all(|plane| plane[lo..hi].iter().all(|sample| *sample == 0.0))
        })
    }

    /// Concatenates the whole tape into planes ready for rendering (the single implementation
    /// of "tape = segments in order").
    pub fn concat_planes(&self) -> Vec<Vec<f32>> {
        let channels = self
            .segments
            .iter()
            .map(|segment| segment.planes.len())
            .max()
            .unwrap_or(0);
        let mut planes = vec![vec![0.0_f32; self.frames]; channels];
        for (segment, base) in self.segments.iter().zip(&self.offsets) {
            let segment: &Segment = segment;
            for (channel, plane) in segment.planes.iter().enumerate() {
                planes[channel][*base..*base + segment.filled]
                    .copy_from_slice(&plane[..segment.filled]);
            }
        }
        planes
    }
}

/// A fixed-size coverage table to a `Vec` (`overrun` or an empty table means the whole
/// segment).
fn segment_ranges(
    ranges: &[Range<usize>],
    len: usize,
    overrun: bool,
    filled: usize,
) -> Vec<Range<usize>> {
    if overrun || len == 0 {
        // One range, still returned as a `Vec` (see the design notes).
        #[allow(clippy::single_range_in_vec_init)]
        return [0..filled].to_vec();
    }
    ranges[..len.min(ranges.len())]
        .iter()
        .filter(|range| range.start < range.end)
        .cloned()
        .collect()
}

/// Merges a range into an ascending, non-overlapping list (adjacent or intersecting ranges
/// merge). The single implementation shared by `raw_tape` and `Tape::covered_ranges`.
fn push_merged(covered: &mut Vec<Range<usize>>, range: Range<usize>) {
    if range.start >= range.end {
        return;
    }
    match covered.last_mut() {
        Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
        _ => covered.push(range),
    }
}

/// Projection metadata of one valid segment of a take.
#[derive(Clone, Copy)]
struct SegmentMeta<'a> {
    take: u64,
    index: usize,
    /// Global recording order (`(take, index)` increases monotonically).
    order: u64,
    segment: &'a Segment,
}

/// Builds tapes from all takes and reports how many segments were dropped (NaN/Inf segments
/// are dropped, not the whole take).
pub fn build_tapes<'a>(takes: &[ProjectionTake<'a>]) -> (Vec<Tape<'a>>, usize) {
    build_tapes_with(takes, |bytes| {
        hifishifter_plugin_core::budget::global_budget().reserve(bytes)
    })
}

/// `build_tapes` with an injected budget (tests use it to verify "budget exhausted => fall back
/// to several clips").
fn build_tapes_with<'a>(
    takes: &[ProjectionTake<'a>],
    mut reserve: impl FnMut(usize) -> Option<hifishifter_plugin_core::budget::Reservation>,
) -> (Vec<Tape<'a>>, usize) {
    let mut dropped = 0_usize;
    // 1. Expand: every valid segment of every take becomes one metadata entry.
    let mut metas: Vec<SegmentMeta<'a>> = Vec::new();
    for take in takes {
        for (index, segment) in take.segments.iter().enumerate() {
            if segment.span().is_empty() || segment.has_nonfinite() {
                dropped += 1;
                continue;
            }
            metas.push(SegmentMeta {
                take: take.id,
                index,
                order: 0,
                segment,
            });
        }
    }
    // Sort by (take, index), not input order: the input order is storage order, not
    // necessarily recording order.
    metas.sort_by_key(|meta| (meta.take, meta.index));
    for (order, meta) in metas.iter_mut().enumerate() {
        meta.order = order as u64;
    }

    // 2. Group segments with a loop identity by (loop_start, loop_end).
    let mut groups: std::collections::BTreeMap<(i64, Option<i64>), Vec<usize>> =
        std::collections::BTreeMap::new();
    for (index, meta) in metas.iter().enumerate() {
        if let Some(loop_start) = meta.segment.loop_start {
            groups
                .entry((loop_start, meta.segment.loop_end))
                .or_default()
                .push(index);
        }
    }

    // 3/4. Cluster + compose.
    let mut consumed = vec![false; metas.len()];
    let mut composites: Vec<(u64, u64, Segment, u64)> = Vec::new();
    for ((loop_start, loop_end), indices) in groups {
        let mut ordered = indices;
        ordered.sort_by_key(|index| metas[*index].order);
        // Old sidecars have no loop_end: the largest segment end in the group is the region end.
        let region_end = loop_end.unwrap_or_else(|| {
            ordered
                .iter()
                .map(|index| metas[*index].segment.span().end)
                .max()
                .unwrap_or(loop_start)
        });
        if region_end <= loop_start {
            continue;
        }
        for cluster in cluster_metas(&metas, &ordered) {
            // Single-segment clusters are not composed: keeps existing clip ids, windows and
            // offsets unchanged.
            if cluster.len() <= 1 {
                continue;
            }
            let Some((segment, fingerprint)) =
                compose_loop_cluster(&metas, &cluster, loop_start, region_end, &mut reserve)
            else {
                // Degrades: when the budget is insufficient keep the segments and let
                // `resolve` produce several clips.
                log::warn!(
                    "[capture] loop region {loop_start}..{region_end}: composition budget unavailable; \
                     keeping the per-pass clips instead"
                );
                continue;
            };
            for index in &cluster {
                consumed[*index] = true;
            }
            let order = cluster
                .iter()
                .map(|index| metas[*index].order)
                .max()
                .unwrap_or(0);
            // The composed tape takes the largest take of the region: `CapturePcm.version` is the
            // cache generation and must advance when a lap is added.
            let take = cluster
                .iter()
                .map(|index| metas[*index].take)
                .max()
                .unwrap_or(0);
            composites.push((take, order, segment, fingerprint));
        }
    }

    // 5. Build tapes: one plain tape per take (including inactive segments), one composed tape
    //    per cluster.
    let mut tapes: Vec<Tape<'a>> = Vec::new();
    let mut take_fingerprints: std::collections::HashMap<u64, Option<u64>> =
        std::collections::HashMap::new();
    for take in takes {
        take_fingerprints
            .entry(take.id)
            .or_insert(take.content_fingerprint);
    }
    for take in takes {
        let indices: Vec<usize> = metas
            .iter()
            .enumerate()
            .filter(|(_, meta)| meta.take == take.id)
            .map(|(index, _)| index)
            .collect();
        if indices.is_empty() {
            continue;
        }
        let mut segments = Vec::with_capacity(indices.len());
        let mut offsets = Vec::with_capacity(indices.len());
        let mut orders = Vec::with_capacity(indices.len());
        let mut active = Vec::with_capacity(indices.len());
        let mut frames = 0usize;
        let mut sample_rate = 0u32;
        for index in indices {
            let meta = &metas[index];
            offsets.push(frames);
            frames = frames.saturating_add(meta.segment.filled);
            orders.push(meta.order);
            active.push(!consumed[index]);
            sample_rate = sample_rate.max(meta.segment.sample_rate);
            segments.push(TapeSegment::Borrowed(meta.segment));
        }
        let content_fingerprint = take_fingerprints
            .get(&take.id)
            .copied()
            .flatten()
            .unwrap_or_else(|| content_fingerprint_of_segments(&segments, sample_rate, frames));
        tapes.push(Tape {
            take: take.id,
            sample_rate,
            segments,
            offsets,
            orders,
            active,
            frames,
            source_key: source_id(take.id),
            loop_region: None,
            content_fingerprint,
        });
    }
    for (take, order, segment, fingerprint) in composites {
        let sample_rate = segment.sample_rate;
        let frames = segment.filled;
        // Read the region identity before moving `segment` into the `TapeSegment`.
        let loop_region = (
            segment.loop_start.unwrap_or(0),
            segment.loop_end.unwrap_or(0),
        );
        let source_key = loop_source_id(loop_region.0, loop_region.1);
        tapes.push(Tape {
            take,
            sample_rate,
            segments: vec![TapeSegment::Owned(Box::new(segment))],
            offsets: vec![0],
            orders: vec![order],
            active: vec![true],
            frames,
            source_key,
            loop_region: Some(loop_region),
            content_fingerprint: fingerprint,
        });
    }
    (tapes, dropped)
}

/// Groups segments (in recording order) into clusters that overlap in project time (overlap,
/// not adjacency, is required).
fn cluster_metas(metas: &[SegmentMeta<'_>], ordered: &[usize]) -> Vec<Vec<usize>> {
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    let mut cluster_end = i64::MIN;
    for &index in ordered {
        let span = metas[index].segment.span();
        if let Some(last) = clusters.last_mut() {
            if span.start < cluster_end {
                last.push(index);
                cluster_end = cluster_end.max(span.end);
                continue;
            }
        }
        clusters.push(vec![index]);
        cluster_end = span.end;
    }
    clusters
}

/// Composes one cluster into one PCM: a later lap overwrites only the frames it actually
/// recorded; coverage is the union of the real coverage of all laps. Returns
/// `(composed segment, content fingerprint)`.
fn compose_loop_cluster(
    metas: &[SegmentMeta<'_>],
    cluster: &[usize],
    loop_start: i64,
    loop_end: i64,
    reserve: &mut impl FnMut(usize) -> Option<hifishifter_plugin_core::budget::Reservation>,
) -> Option<(Segment, u64)> {
    let origin = cluster
        .iter()
        .map(|index| metas[*index].segment.span().start)
        .min()?;
    let end = cluster
        .iter()
        .map(|index| metas[*index].segment.span().end)
        .max()?;
    let filled = usize::try_from(end.checked_sub(origin)?).ok()?;
    if filled == 0 {
        return None;
    }
    let channels = cluster
        .iter()
        .map(|index| metas[*index].segment.planes.len())
        .max()
        .unwrap_or(0)
        .clamp(1, 2);
    let bytes = filled
        .checked_mul(channels)?
        .checked_mul(std::mem::size_of::<f32>())?;
    let reservation = reserve(bytes)?;
    let sample_rate = cluster
        .iter()
        .map(|index| metas[*index].segment.sample_rate)
        .max()
        .unwrap_or(0);
    let mut planes = vec![vec![0.0_f32; filled]; channels];
    let mut covered: Vec<Range<usize>> = Vec::new();
    // Must go from oldest to newest recording: a later lap overwrites an earlier one.
    for &index in cluster {
        let segment = metas[index].segment;
        let offset = usize::try_from(segment.origin.checked_sub(origin)?).ok()?;
        for range in segment_ranges(
            &segment.coverage,
            segment.coverage_len,
            segment.coverage_overrun,
            segment.filled,
        ) {
            let start = offset.checked_add(range.start)?;
            let end = offset.checked_add(range.end)?.min(filled);
            if start >= end {
                continue;
            }
            let mut copied = false;
            for (channel, plane) in planes.iter_mut().enumerate().take(channels) {
                // A mono segment is copied to both output planes (same as `raw_tape`).
                let Some(source) = segment
                    .planes
                    .get(channel)
                    .or_else(|| segment.planes.first())
                else {
                    continue;
                };
                let len = end - start;
                if source.len() >= range.end {
                    plane[start..end].copy_from_slice(&source[range.start..range.start + len]);
                    copied = true;
                }
            }
            // Claim only frames really copied: a plane shorter than declared is malformed data.
            if copied {
                covered.push(start..end);
            }
        }
    }
    // Sort coverage ranges by coordinate before merging: arrival order is not coordinate
    // order, and `push_merged` accepts only ascending input.
    covered.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in covered {
        push_merged(&mut merged, range);
    }
    let mut coverage = std::array::from_fn(|_| 0..0);
    let mut coverage_len = 0_usize;
    let mut coverage_overrun = false;
    for range in merged {
        if coverage_len >= COVERAGE_SLOTS {
            // Slots exhausted: degrade to "the whole segment counts as recorded" (the
            // `Segment::coverage` convention).
            coverage_overrun = true;
            coverage_len = 0;
            break;
        }
        coverage[coverage_len] = range;
        coverage_len += 1;
    }
    let mut peak = [0.0_f32; 2];
    for (channel, plane) in planes.iter().enumerate() {
        peak[channel.min(1)] = plane.iter().fold(0.0_f32, |acc, value| {
            if value.is_finite() {
                acc.max(value.abs())
            } else {
                acc
            }
        });
    }
    let fingerprint = content_fingerprint_of_planes(&planes, sample_rate);
    Some((
        Segment {
            origin,
            sample_rate,
            planes,
            filled,
            loss: SegmentLoss::First,
            loop_start: Some(loop_start),
            loop_end: Some(loop_end),
            pass_id: 0,
            source_key: Some(loop_source_id(loop_start, loop_end)),
            peak,
            closed: ClosedReason::Stopped,
            coverage,
            coverage_len,
            coverage_overrun,
            _reservation: Some(reservation),
        },
        fingerprint,
    ))
}

/// Content fingerprint (first 8 bytes of BLAKE3) of a tape's segments, hashed over the
/// concatenated planes so a different segment split of the same content hits the same cache.
fn content_fingerprint_of_segments(
    segments: &[TapeSegment<'_>],
    sample_rate: u32,
    frames: usize,
) -> u64 {
    let channels = segments
        .iter()
        .map(|segment| segment.planes.len())
        .max()
        .unwrap_or(0);
    let mut planes = vec![vec![0.0_f32; frames]; channels];
    let mut base = 0usize;
    for segment in segments {
        for (channel, plane) in segment.planes.iter().enumerate() {
            planes[channel][base..base + segment.filled].copy_from_slice(&plane[..segment.filled]);
        }
        base += segment.filled;
    }
    content_fingerprint_of_planes(&planes, sample_rate)
}

/// Content fingerprint of planes (sample rate + channels + frames + per-sample bits).
fn content_fingerprint_of_planes(planes: &[Vec<f32>], sample_rate: u32) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hfs-capture-tape-v1");
    hasher.update(&sample_rate.to_le_bytes());
    hasher.update(&(planes.len() as u32).to_le_bytes());
    hasher.update(&(planes.first().map(Vec::len).unwrap_or(0) as u64).to_le_bytes());
    for plane in planes {
        for sample in plane {
            hasher.update(&sample.to_le_bytes());
        }
    }
    let digest = hasher.finalize();
    u64::from_le_bytes(digest.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// Source id of a loop-composed tape (stable identity = region start + end).
pub fn loop_source_id(loop_start: i64, loop_end: i64) -> String {
    format!("capture://loop/{loop_start}/{loop_end}")
}

/// Builds the source PCM table from tapes (shared by rendering and the waveform). Tapes with
/// no active segment are not published.
pub fn sources_from_tapes(
    tapes: &[Tape<'_>],
) -> std::collections::HashMap<String, std::sync::Arc<crate::types::CapturePcm>> {
    tapes
        .iter()
        .filter(|tape| tape.has_active())
        .map(|tape| {
            (
                tape.source_key(),
                std::sync::Arc::new(crate::types::CapturePcm {
                    // T-S1-1: coverage travels with the source, so downstream can tell
                    // unrecorded zeros from real silence.
                    covered: tape.covered_ranges(),
                    sample_rate: tape.sample_rate,
                    planes: tape.concat_planes(),
                    version: tape.take,
                    _reservation: None,
                }),
            )
        })
        .collect()
}

/// Content id to analysis fingerprint. Changed composed content must change the cache key.
pub fn fingerprints_from_tapes(tapes: &[Tape<'_>]) -> std::collections::HashMap<String, u64> {
    tapes
        .iter()
        .map(|tape| (tape.source_key(), tape.content_fingerprint()))
        .collect()
}

/// Frame count of a project interval (clamped at 0).
fn frames_of(span: &Range<i64>) -> usize {
    (span.end - span.start).max(0) as usize
}

/// A project interval with overlaps resolved, pointing at a contiguous window of one tape.
#[derive(Debug, Clone)]
struct Piece {
    /// Project sample interval (half-open).
    span: Range<i64>,
    /// Owning tape (index into `tapes`).
    tape: usize,
    /// Frame offset of the interval start within the tape.
    offset: usize,
    /// Recording order, the only sort key of `resolve` (comparable across tapes).
    order: u64,
}

/// Turns the segments of all tapes into pieces to lay out (skips `active = false` segments).
fn pieces_from_tapes(tapes: &[Tape<'_>]) -> Vec<Piece> {
    let mut seeds = Vec::new();
    for (tape_index, tape) in tapes.iter().enumerate() {
        for (index, segment) in tape.segments.iter().enumerate() {
            if !tape.active[index] {
                continue;
            }
            if let Some(piece) = clamp_piece(Piece {
                span: segment.span(),
                tape: tape_index,
                offset: tape.offsets[index],
                order: tape.orders[index],
            }) {
                seeds.push(piece);
            }
        }
    }
    seeds
}

/// The "final pieces" entry shared by the projection and the raw tape.
fn resolved_pieces(tapes: &[Tape<'_>]) -> Vec<Piece> {
    coalesce(resolve(pieces_from_tapes(tapes)))
}

/// Result summary of one projection (for the status bar and diagnostics).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimelineSummary {
    /// Number of clips produced.
    pub clips: usize,
    /// Project frames covered by clips (excluding empty gaps).
    pub covered_frames: u64,
    /// Project frames spanned by the whole timeline (including gaps).
    pub spanned_frames: u64,
    /// Number of dropped reversed/invalid segments.
    pub dropped_segments: usize,
    /// Number of segments with a loop identity (host cycle metadata, or a wrap detected by
    /// capture). A diagnostic reading; overlaps are still decided by recording order (see
    /// [`resolved_pieces`]).
    pub loop_passes: usize,
    /// Number of loop-composition regions (one composed clip candidate each). Differs from
    /// `loop_passes`: a region can have many laps, or no composition when the budget is short.
    pub loop_regions: usize,
}

/// Projects the segments of **all** takes into one timeline. `bpm` comes from the caller
/// (default when the host tempo is unknown). Invalid segments are dropped and counted.
pub fn project(takes: &[ProjectionTake<'_>], bpm: f64) -> (TimelineState, TimelineSummary) {
    let (tapes, dropped_segments) = build_tapes(takes);
    project_tapes(&tapes, dropped_segments, bpm)
}

/// Projects the timeline from tapes that are already built (lets `CaptureStore` get timeline,
/// sources and fingerprints in one pass).
pub fn project_tapes(
    tapes: &[Tape<'_>],
    dropped_segments: usize,
    bpm: f64,
) -> (TimelineState, TimelineSummary) {
    let mut summary = TimelineSummary {
        dropped_segments,
        // Count only raw segments of plain tapes: composed segments also carry `loop_start`.
        loop_passes: tapes
            .iter()
            .filter(|tape| !tape.is_composite())
            .flat_map(|tape| tape.segments.iter())
            .filter(|segment| segment.loop_start.is_some())
            .count(),
        loop_regions: tapes.iter().filter(|tape| tape.is_composite()).count(),
        ..TimelineSummary::default()
    };

    let mut timeline = TimelineState {
        bpm: if bpm.is_finite() && bpm > 0.0 {
            bpm
        } else {
            120.0
        },
        ..TimelineState::default()
    };
    // Clear first: `TimelineState::default()` ships a "Main" track that would stay empty.
    timeline.tracks.clear();
    timeline.selected_track_id = Some(CAPTURE_TRACK_ID.to_owned());
    let capture_track: hifishifter_kernel::state::Track = match serde_json::from_value(json!({
        "id": CAPTURE_TRACK_ID,
        "name": CAPTURE_TRACK_NAME,
        "order": 0,
        // Compose is on by default: this track exists only to be processed (see the design
        // notes); with no curves the vocoder never runs, so the sound is unchanged.
        "compose_enabled": true,
    })) {
        Ok(track) => track,
        Err(error) => {
            // Degrade instead of panic: this path runs on the host UI thread.
            log::error!("[capture] the capture track could not be built: {error}");
            return (timeline, summary);
        }
    };
    timeline.tracks.push(capture_track);

    let pieces = resolved_pieces(tapes);

    let mut index = 0_usize;
    for piece in pieces {
        let tape = &tapes[piece.tape];
        let rate = tape.sample_rate.max(1) as f64;
        let frames = frames_of(&piece.span);
        summary.spanned_frames += frames as u64;
        // Silence is judged per whole piece, not per segment or block (see the design notes).
        if tape.is_silent(piece.offset, frames) {
            continue;
        }
        summary.covered_frames += frames as u64;
        index += 1;
        let source = tape.source_key();
        let start_sec = piece.span.start as f64 / rate;
        let length_sec = frames as f64 / rate;
        let source_start_sec = piece.offset as f64 / rate;
        let source_end_sec = (piece.offset + frames) as f64 / rate;
        let id = tape.clip_id(piece.offset);
        // The name carries the duration (position is already drawn) plus the piece index.
        let name = format!("#{index} @ {length_sec:.3}s");
        // A short clip cannot fade 2 ms on both sides; clamp to half its length.
        let edge_fade = CAPTURE_EDGE_FADE_SEC.min(length_sec / 2.0);
        // T-A1-5: the 2 ms fade is added only on the real outer edges of the take; internal
        // boundaries are handled by `edge_gain` (see the design notes).
        let at_take_head = piece.offset == 0;
        let at_take_tail = piece.offset + frames >= tape.frames();
        let mut clip: hifishifter_kernel::state::Clip = match serde_json::from_value(json!({
            "id": id,
            "track_id": CAPTURE_TRACK_ID,
            "name": name,
            "start_sec": start_sec,
            "length_sec": length_sec,
            "fade_in_sec": if at_take_head { edge_fade } else { 0.0 },
            "fade_out_sec": if at_take_tail { edge_fade } else { 0.0 },
        })) {
            Ok(clip) => clip,
            Err(error) => {
                log::error!("[capture] clip {id} could not be built: {error}");
                continue;
            }
        };

        // `duration_*` is the length of the whole tape ("how long is this media"); the piece
        // length lives in `length_sec`.
        // Degrade instead of panic: `build` runs on the `capture_status` path on the host UI
        // thread without `catch_unwind`; log one error, skip this piece, continue.
        let take: hifishifter_kernel::state::ClipTake = match serde_json::from_value(json!({
            "id": format!("{id}_take_1"),
            "name": name,
            "source_path": source,
            // Content identity = source key + fingerprint; both are required (see the design
            // notes).
            "content_id": source,
            "source_start_sec": source_start_sec,
            "source_end_sec": source_end_sec,
            "source_sample_rate": tape.sample_rate,
            "duration_sec": tape.frames() as f64 / rate,
            "duration_frames": tape.frames() as u64,
            "playback_rate": 1.0,
        })) {
            Ok(take) => take,
            Err(error) => {
                log::error!("[capture] take for clip {id} could not be built: {error}");
                continue;
            }
        };
        clip.takes.push(take);
        clip.active_take_id = Some(format!("{id}_take_1"));
        clip.normalize_takes();
        timeline.clips.push(clip);
    }
    timeline
        .clips
        .sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    summary.clips = timeline.clips.len();
    timeline.project_sec = timeline
        .clips
        .iter()
        .map(|clip| clip.start_sec + clip.length_sec)
        .fold(0.0_f64, f64::max);
    (timeline, summary)
}

/// Segment-wise map from tape frame to project frame, from the same overlap result as the
/// projection (shares `resolved_pieces`). Sorted by take, then in-tape offset.
pub fn project_map(tapes: &[Tape<'_>]) -> Vec<crate::project_map::ProjectMapSegment> {
    let mut segments = Vec::new();
    for piece in resolved_pieces(tapes) {
        let tape = &tapes[piece.tape];
        let frames = frames_of(&piece.span);
        if frames == 0 {
            continue;
        }
        segments.push(crate::project_map::ProjectMapSegment {
            tape_start: piece.offset as i64,
            tape_end: (piece.offset + frames) as i64,
            project_start: piece.span.start,
            take: tape.take,
        });
    }
    segments.sort_by_key(|segment| (segment.take, segment.tape_start));
    segments.truncate(crate::project_map::PROJECT_MAP_SLOTS);
    segments
}

/// Computes the map directly from projection input (`CaptureStore` uses it when rebuilding the
/// projection cache).
pub fn project_map_from_takes(
    takes: &[ProjectionTake<'_>],
) -> Vec<crate::project_map::ProjectMapSegment> {
    let (tapes, _) = build_tapes(takes);
    project_map(&tapes)
}

/// The unprocessed PCM of the material: projected pieces laid at their project positions
/// (the "raw tape"). Samples are copied directly, not via `mix_plain_regions` (see the design
/// notes).
pub fn raw_tape(takes: &[ProjectionTake<'_>]) -> Option<CaptureTape> {
    let (tapes, _) = build_tapes(takes);
    let pieces = resolved_pieces(&tapes);
    if pieces.is_empty() {
        return None;
    }
    // Largest sample rate as output domain: capture stops on a rate change, so rates are
    // equal anyway; this is only a fallback.
    let rate = tapes
        .iter()
        .map(|tape| tape.sample_rate)
        .max()
        .filter(|rate| *rate > 0)?;
    let start = pieces.iter().map(|piece| piece.span.start).min()?;
    let end = pieces.iter().map(|piece| piece.span.end).max()?;
    let frames = usize::try_from(end.checked_sub(start)?).ok()?;
    if frames == 0 {
        return None;
    }
    let bytes = frames.checked_mul(8)?;
    let reservation = hifishifter_plugin_core::budget::global_budget().reserve(bytes)?;
    let mut left = vec![0.0_f32; frames];
    let mut right = vec![0.0_f32; frames];
    // T1: true coverage in the host frame domain (frames copied from host samples only).
    // Empty = "the whole snapshot counts as recorded" (old sidecar / ARA path semantics).
    let mut covered: Vec<std::ops::Range<i64>> = Vec::new();
    for piece in pieces {
        let tape = &tapes[piece.tape];
        // Convert each piece to the output domain with its own rate (identity at equal rates).
        let scale = tape.sample_rate.max(1) as f64 / rate as f64;
        let base = ((piece.span.start - start) as f64 * scale).round() as i64;
        let count = frames_of(&piece.span);
        for (segment, segment_base, lo, hi) in tape.covered_slices(piece.offset, count) {
            let Some(source_left) = segment.planes.first() else {
                continue;
            };
            for local in lo..hi {
                // Holes must not shift later samples forward: the destination is the frame's
                // absolute tape position (`segment_base + local`, minus the piece start), not
                // "frames written so far".
                let tape_frame = (segment_base + local) as i64 - piece.offset as i64;
                let target = base + (tape_frame as f64 * scale).round() as i64;
                if target < 0 || target as usize >= frames {
                    continue;
                }
                let target = target as usize;
                left[target] = source_left[local];
                right[target] = match segment.planes.get(1) {
                    // Mono capture: both output planes get the same content (as `pass_through`).
                    Some(plane) if plane.len() > local => plane[local],
                    _ => source_left[local],
                };
                // Record "this frame is ours in the host frame domain"; merge adjacent ranges.
                let host = start.saturating_add(target as i64);
                match covered.last_mut() {
                    Some(last) if last.end == host => last.end = host.saturating_add(1),
                    _ => covered.push(host..host.saturating_add(1)),
                }
            }
        }
    }
    let mut snapshot = CaptureTape {
        sample_rate: rate,
        origin_sample: start,
        left,
        right,
        covered,
        reservation: Some(reservation),
    };
    // Same discipline as the composition path: merge only bit-identical content; merging
    // returns the budget.
    let _ = snapshot.compact_mono();
    Some(snapshot)
}

/// Lead-in reading of one recording: how many frames before our claimed ownership we did not
/// receive. Read-only facts; they separate the two causes of the start-of-playback click on
/// one log line (see the design notes).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LeadIn {
    /// Offset in the tape of the first frame that is ours (frames). Empty = none is ours.
    pub synthetic_frames: u64,
    /// Offset in the tape of the first non-zero sample (seconds). `None` = all zero.
    pub first_signal_sec: Option<f64>,
    /// False hole: non-zero samples exist before `synthetic_frames` (a real recording
    /// excluded by the coverage table; see the design notes).
    pub falsified: bool,
}

/// Measures the lead-in of one recording (see [`LeadIn`]). Read-only.
pub fn lead_in(segments: &[Segment]) -> LeadIn {
    let takes = [ProjectionTake {
        id: 0,
        segments,
        content_fingerprint: None,
    }];
    let (tapes, _) = build_tapes(&takes);
    let Some(tape) = tapes.first() else {
        return LeadIn::default();
    };
    let synthetic_frames = tape
        .covered_ranges()
        .first()
        .map(|range| range.start as u64)
        .unwrap_or(tape.frames() as u64);
    let rate = tape.sample_rate.max(1) as f64;
    let mut first_signal_sec = None;
    for (segment, base) in tape.segments.iter().zip(&tape.offsets) {
        let Some(plane) = segment.planes.first() else {
            continue;
        };
        if let Some(index) = plane.iter().position(|sample| *sample != 0.0) {
            first_signal_sec = Some((*base + index) as f64 / rate);
            break;
        }
    }
    // False hole: the first non-zero sample lies in the stretch we claim is not ours. One frame
    // of tolerance: both readings are rounded to frames.
    let falsified =
        first_signal_sec.is_some_and(|sec| (sec * rate).round() as u64 + 1 < synthetic_frames);
    LeadIn {
        synthetic_frames,
        first_signal_sec,
        falsified,
    }
}

/// Projection of a single take (convenience entry; same semantics as [`project`]).
pub fn build(segments: &[Segment], take_id: u64, bpm: f64) -> (TimelineState, TimelineSummary) {
    project(
        &[ProjectionTake {
            id: take_id,
            segments,
            content_fingerprint: None,
        }],
        bpm,
    )
}

/// Material id: one source per take (see the design notes).
pub fn source_id(take_id: u64) -> String {
    format!("capture://{take_id}")
}

/// Clip id. Stable: the same in-tape audio of the same take always gets the same id; the key
/// is `(take, in-tape offset)` (see the design notes).
pub fn clip_id(take_id: u64, offset: usize) -> String {
    format!("capture-clip-{take_id}-{offset}")
}

/// Clamps negative-start clips of an already assembled Capture timeline to project 0 (window,
/// source offset and fade/snap offsets move together).
///
/// Returns the number of clamped clips (the caller logs once, rate limited).
pub fn clamp_timeline_to_project(timeline: &mut TimelineState) -> usize {
    let mut trimmed = 0_usize;
    timeline.clips.retain_mut(|clip| {
        if !clip.start_sec.is_finite() || clip.start_sec >= 0.0 {
            return true;
        }
        let pre = -clip.start_sec;
        if !pre.is_finite() || !clip.length_sec.is_finite() || clip.length_sec <= pre {
            return false;
        }
        clip.start_sec = 0.0;
        clip.length_sec -= pre;
        let rate = if clip.playback_rate().is_finite() && clip.playback_rate() > 0.0 {
            clip.playback_rate() as f64
        } else {
            1.0
        };
        let source_shift = pre * rate;
        if clip.reversed() {
            clip.set_source_end_sec(clip.source_end_sec() - source_shift);
        } else {
            clip.set_source_start_sec(clip.source_start_sec() + source_shift);
        }
        // Fade-in and snap offsets are relative to the clip start; they move by the same `pre`.
        clip.fade_in_sec = (clip.fade_in_sec - pre).max(0.0);
        clip.snap_offset_sec = (clip.snap_offset_sec - pre).max(0.0);
        trimmed += 1;
        true
    });
    if trimmed > 0 {
        timeline.project_sec = timeline
            .clips
            .iter()
            .map(|clip| clip.start_sec + clip.length_sec)
            .fold(0.0_f64, f64::max);
    }
    trimmed
}

/// Clamps a negative project interval to the material domain `[0, inf)` (interval and source
/// offset together).
fn clamp_piece(piece: Piece) -> Option<Piece> {
    if piece.span.start >= 0 {
        return Some(piece);
    }
    let frames = frames_of(&piece.span);
    if frames == 0 {
        return None;
    }
    let skip = piece
        .span
        .start
        .saturating_neg()
        .min(i64::try_from(frames).unwrap_or(i64::MAX)) as usize;
    if skip >= frames {
        return None;
    }
    Some(Piece {
        span: 0..piece.span.end,
        offset: piece.offset.saturating_add(skip),
        ..piece
    })
}

/// Lays pieces out as disjoint intervals by "the later wins".
fn resolve(mut seeds: Vec<Piece>) -> Vec<Piece> {
    // Sort by the segment-level recording order `order`, not project position, and not
    // `(tape, offset)`: "later" means recording order (see the design notes).
    seeds.sort_by_key(|piece| piece.order);
    let mut pieces: Vec<Piece> = Vec::new();
    for seed in seeds {
        let span = seed.span.clone();
        let mut next: Vec<Piece> = Vec::with_capacity(pieces.len() + 1);
        for piece in pieces.drain(..) {
            if piece.span.end <= span.start || piece.span.start >= span.end {
                next.push(piece);
                continue;
            }
            // Left remainder: offset unchanged.
            if piece.span.start < span.start {
                next.push(Piece {
                    span: piece.span.start..span.start,
                    ..piece.clone()
                });
            }
            // Right remainder: offset grows by the length that was cut off.
            if piece.span.end > span.end {
                let consumed = (span.end - piece.span.start) as usize;
                next.push(Piece {
                    span: span.end..piece.span.end,
                    offset: piece.offset + consumed,
                    ..piece.clone()
                });
            }
        }
        next.push(seed);
        next.sort_by_key(|piece| piece.span.start);
        pieces = next;
    }
    pieces
}

/// Merges pieces that are contiguous in both the project direction and the in-tape direction
/// (and belong to the same take): they are one continuous piece of audio.
fn coalesce(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for piece in pieces {
        match out.last_mut() {
            Some(last)
                if last.tape == piece.tape
                    && last.span.end == piece.span.start
                    && last.offset + frames_of(&last.span) == piece.offset =>
            {
                last.span.end = piece.span.end;
            }
            _ => out.push(piece),
        }
    }
    out
}

#[cfg(test)]
mod tests;
