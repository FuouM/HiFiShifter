//! Tape-frame to project-frame mapping: translates "which frame was fed" into "which project
//! frame".
//!
//! Audio thread: readers are lock-free (seqlock) with bounded retries.
//!
//! Design notes: docs/backend/hifishifter-capture/project_map.md

use crate::alignment_tracker::MAX_ALIGNMENT_CANDIDATES;
use crate::tape_index::{self, BlockCandidateSet, ProbeBlock, TapeProbe};
use hifishifter_plugin_core::sync::MutexExt;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Number of segments the map holds. Beyond it the table is truncated, not grown (see the
/// design notes).
pub const PROJECT_MAP_SLOTS: usize = 16;

/// One table entry: tape frames `[tape_start, tape_end)` map to project frames
/// `project_start + (t - tape_start)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectMapSegment {
    pub tape_start: i64,
    pub tape_end: i64,
    pub project_start: i64,
    /// Which recording (take number) this segment belongs to; only disambiguates multiple takes.
    pub take: u64,
}

impl ProjectMapSegment {
    pub fn frames(&self) -> i64 {
        self.tape_end.saturating_sub(self.tape_start)
    }

    /// End of the project range `[project_start, project_start + frames)`.
    pub fn project_end(&self) -> i64 {
        self.project_start.saturating_add(self.frames())
    }

    /// Whether this tape frame falls inside the segment.
    pub fn covers(&self, tape_frame: i64) -> bool {
        tape_frame >= self.tape_start && tape_frame < self.tape_end
    }
}

/// Selection policy for "where is feed-domain frame 0 in the project" (env var
/// `HFS_CAPTURE_ANCHOR`). Why it is switchable: see the design notes.
///
/// - `Auto` (default): anchors on evidence only. In the transport domain that is a host reading
///   inside the clip's project window (the playhead). In the pinned domain `hint` is no evidence
///   (Render As leaves the last cursor there); only a unique candidate of the content index is.
///   Otherwise no anchor (passthrough), never the clip start.
/// - `Playhead`: force the playhead (field comparison).
/// - `Clip`: force the clip start (field comparison).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AnchorPolicy {
    #[default]
    Auto,
    Playhead,
    Clip,
    /// Accept only the content index: pass through rather than guess a position (a no-guess control
    /// for diagnosis; `Auto` does the same in the pinned domain).
    Content,
}

impl AnchorPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Playhead => "playhead",
            Self::Clip => "clip",
            Self::Content => "content",
        }
    }
}

/// The domain an anchor is solved in. The same `hint` is evidence in one and not in the other, so
/// it is a type and not a comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorPositionDomain {
    /// The host reports a moving position (domain of `HostClock`).
    Transport,
    /// The host pins `projectTimeSamples` (domain of `feed_local`): the reading is just the last
    /// number.
    Pinned,
}

/// Which evidence the anchor came from; it must be readable in logs because the evidence and
/// the decision are different things.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorSource {
    /// The host's position in the transport domain lies in the clip's project window => it is the
    /// playhead; or `Playhead` is forced.
    Playhead,
    /// **Forced** clip start (`HFS_CAPTURE_ANCHOR=clip`); `Auto` never falls back to it.
    Clip,
    /// Content index: the only candidate of an exhaustive lookup gave `project_zero`. A separate
    /// source because it answers a different question (identity, not position).
    Content,
}

impl AnchorSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Playhead => "playhead",
            Self::Clip => "clip",
            Self::Content => "content",
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::Playhead => 1,
            Self::Clip => 2,
            Self::Content => 3,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Playhead),
            2 => Some(Self::Clip),
            3 => Some(Self::Content),
            _ => None,
        }
    }
}

/// Project anchor of a pinned feed stream: which project frame feed-domain frame 0 lands on.
/// An explicit value so it has a source, a log line and tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedAnchor {
    /// Feed-domain 0 => project frame.
    pub project_zero: i64,
    /// How far this feed stream can still go (frames). Past it there is no mapping (output
    /// falls back to pass-through).
    pub feed_end: i64,
    /// Which take this segment belongs to (disambiguation and diagnostics).
    pub take: u64,
    pub source: AnchorSource,
}

impl FeedAnchor {
    /// Whether the frame lies in this feed stream's coverage.
    pub fn covers(&self, feed_tape: i64) -> bool {
        feed_tape >= 0 && feed_tape < self.feed_end
    }

    /// Feed frame to project frame; out of range answers `None` (caller passes through).
    pub fn project(&self, feed_tape: i64) -> Option<i64> {
        if !self.covers(feed_tape) {
            return None;
        }
        Some(self.project_zero.saturating_add(feed_tape))
    }
}

/// A project origin found by the content index: only where feed frame 0 is. It has no end, because
/// it holds for the whole feed stream; [`ProjectMapSegment`] answers per frame what is covered
/// (several segments, holes, punch-ins).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorOrigin {
    pub project_zero: i64,
    pub take: u64,
    pub source: AnchorSource,
}

/// Lock-free segment map (seqlock). A table rather than one `FeedAnchor` because the current
/// segment depends on each block's feed frame number.
pub struct ProjectMapCell {
    epoch: AtomicU64,
    len: AtomicUsize,
    revision: AtomicU64,
    tape_start: [AtomicI64; PROJECT_MAP_SLOTS],
    tape_end: [AtomicI64; PROJECT_MAP_SLOTS],
    project_start: [AtomicI64; PROJECT_MAP_SLOTS],
    take: [AtomicU64; PROJECT_MAP_SLOTS],
    /// Leaf slot of the content index (see [`crate::tape_index`]). Leaf lock: only one `clone()`
    /// inside the lock, all work outside. The audio thread takes it only on pinned blocks.
    probe: Mutex<Option<Arc<TapeProbe>>>,
}

impl Default for ProjectMapCell {
    fn default() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            len: AtomicUsize::new(0),
            revision: AtomicU64::new(0),
            tape_start: std::array::from_fn(|_| AtomicI64::new(0)),
            tape_end: std::array::from_fn(|_| AtomicI64::new(0)),
            project_start: std::array::from_fn(|_| AtomicI64::new(0)),
            take: std::array::from_fn(|_| AtomicU64::new(0)),
            probe: Mutex::new(None),
        }
    }
}

const READ_ATTEMPTS: usize = 4;

impl ProjectMapCell {
    /// Publishes a new table (**non-audio threads only**: promote / projection rebuild).
    pub fn publish(&self, revision: u64, segments: &[ProjectMapSegment]) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        let len = segments.len().min(PROJECT_MAP_SLOTS);
        for (index, segment) in segments.iter().take(len).enumerate() {
            self.tape_start[index].store(segment.tape_start, Ordering::Relaxed);
            self.tape_end[index].store(segment.tape_end, Ordering::Relaxed);
            self.project_start[index].store(segment.project_start, Ordering::Relaxed);
            self.take[index].store(segment.take, Ordering::Relaxed);
        }
        self.len.store(len, Ordering::Relaxed);
        self.revision.store(revision, Ordering::Relaxed);
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Clears the table (material cleared / new project).
    pub fn clear(&self) {
        self.publish(0, &[]);
    }

    /// Generation of the current table (diagnostics).
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn len(&self) -> usize {
        self.len.load(Ordering::Acquire).min(PROJECT_MAP_SLOTS)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Project frame of a content origin: `project = zero + feed_tape`, if a segment covers it.
    pub fn project_frame_for_origin(&self, origin: &AnchorOrigin, feed_tape: i64) -> Option<i64> {
        let project = origin.project_zero.checked_add(feed_tape)?;
        let (segments, len) = self.read_segments()?;
        segments[..len]
            .iter()
            .any(|segment| {
                segment.take == origin.take
                    && project >= segment.project_start
                    && project < segment.project_end()
            })
            .then_some(project)
    }

    /// Project anchor of a feed stream, without a block and so without content candidates. Solved
    /// in the pinned domain: `Auto` returns `None` (passthrough) and leaves the answer to
    /// `alignment_probe`; `Playhead` and `Clip` stay forced. Also `None` when the table is empty or
    /// being written.
    pub fn anchor(&self, hint: i64, policy: AnchorPolicy) -> Option<FeedAnchor> {
        self.alignment_probe(hint, policy, None, AnchorPositionDomain::Pinned, &[])
            .anchor
    }

    /// One block's full alignment probe. `block_candidates` is the exhaustive lookup of the block
    /// in the tape; `continuations` gives, for each live candidate, the sample correlation at `zero
    /// + frames_before`. `hint` only matters to the position rule.
    pub fn alignment_probe(
        &self,
        hint: i64,
        policy: AnchorPolicy,
        block: Option<ProbeBlock<'_>>,
        domain: AnchorPositionDomain,
        candidate_zeros: &[i64],
    ) -> AnchorOutcome {
        let Some((segments, len)) = self.read_segments() else {
            return AnchorOutcome::default();
        };
        let segments = &segments[..len];
        let position_anchor_suppressed = matches!(policy, AnchorPolicy::Auto)
            && domain == AnchorPositionDomain::Pinned
            && containing_anchor(segments, hint).is_some();
        let anchor = positional_anchor(segments, hint, policy, domain);
        // Forced policies (`HFS_CAPTURE_ANCHOR=playhead|clip`) and the off switch
        // (`HFS_CAPTURE_PROBE=off`) use the position rule; the content check must not bypass
        // them or the one-key comparison breaks.
        if matches!(policy, AnchorPolicy::Playhead | AnchorPolicy::Clip)
            || !tape_index::alignment_enabled()
        {
            return AnchorOutcome {
                anchor,
                block_candidates: BlockCandidateSet::default(),
                continuations: [None; MAX_ALIGNMENT_CANDIDATES],
                continuation_len: 0,
                position_anchor_suppressed,
                index_ready: false,
            };
        }
        let mut outcome = AnchorOutcome {
            anchor,
            position_anchor_suppressed,
            ..AnchorOutcome::default()
        };
        let Some(probe) = self.probe_snapshot() else {
            return outcome;
        };
        outcome.index_ready = probe.index.is_some();
        let Some(block) = block else {
            return outcome;
        };
        let Some(index) = probe.index.as_deref() else {
            return outcome;
        };
        outcome.block_candidates = index.match_block(&block, segments);
        let continuation_len = candidate_zeros.len().min(MAX_ALIGNMENT_CANDIDATES);
        for (slot, zero) in outcome
            .continuations
            .iter_mut()
            .zip(candidate_zeros.iter().take(continuation_len))
        {
            *slot = index.continuation_ncc(&block, *zero, block.frames_before);
        }
        outcome.continuation_len = continuation_len as u8;
        outcome
    }

    /// Checks a final content anchor against this block: the samples must still agree.
    pub fn alignment_continuation(&self, block: &ProbeBlock<'_>, zero: i64) -> Option<f32> {
        let probe = self.probe_snapshot()?;
        let index = probe.index.as_deref()?;
        index.continuation_ncc(block, zero, block.frames_before)
    }

    /// Publishes (or withdraws) the content index. Non-audio threads only, and in the **same**
    /// publication as the samples.
    pub fn publish_probe(&self, probe: Option<Arc<TapeProbe>>) {
        *self.probe.lock_or_recover() = probe;
    }

    /// Takes a reference to the locator (leaf lock: one `clone()` inside).
    fn probe_snapshot(&self) -> Option<Arc<TapeProbe>> {
        hifishifter_plugin_core::sync::try_lock_or_recover(&self.probe)
            .and_then(|slot| slot.clone())
    }

    /// One seqlock read: copies the whole table into a fixed array. Do not run the probe
    /// inside the read region (it takes hundreds of microseconds and would be retried on
    /// every writer collision).
    fn read_segments(&self) -> Option<([ProjectMapSegment; PROJECT_MAP_SLOTS], usize)> {
        for _ in 0..READ_ATTEMPTS {
            let before = self.epoch.load(Ordering::Acquire);
            if before & 1 == 1 {
                continue;
            }
            let len = self.len.load(Ordering::Relaxed).min(PROJECT_MAP_SLOTS);
            let mut segments = [ProjectMapSegment {
                tape_start: 0,
                tape_end: 0,
                project_start: 0,
                take: 0,
            }; PROJECT_MAP_SLOTS];
            for (index, segment) in segments.iter_mut().take(len).enumerate() {
                segment.tape_start = self.tape_start[index].load(Ordering::Relaxed);
                segment.tape_end = self.tape_end[index].load(Ordering::Relaxed);
                segment.project_start = self.project_start[index].load(Ordering::Relaxed);
                segment.take = self.take[index].load(Ordering::Relaxed);
            }
            let after = self.epoch.load(Ordering::Acquire);
            if before == after {
                return Some((segments, len));
            }
        }
        None
    }
}

/// Full result of one anchor solve: position anchor, the block's candidates and the live
/// candidates' continuations.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorOutcome {
    /// Anchor by the position rule (forced `Playhead` / `Clip`, or `Auto` in the transport domain).
    pub anchor: Option<FeedAnchor>,
    /// Every `project_zero` this block has in the tape.
    pub block_candidates: BlockCandidateSet,
    /// Sample correlation at each given candidate's predicted position; `None` = nothing to
    /// compare.
    pub continuations: [Option<f32>; MAX_ALIGNMENT_CANDIDATES],
    /// How many continuations are valid.
    pub continuation_len: u8,
    /// `hint` was inside the clip window, but the pinned domain does not take it (diagnostics).
    pub position_anchor_suppressed: bool,
    /// The content index was available (false = no candidates, passthrough).
    pub index_ready: bool,
}

/// Only `Auto` in the transport domain takes a `hint` inside the window as evidence. The one place
/// that decides it, for the early exit and the normal probe alike.
fn positional_anchor(
    segments: &[ProjectMapSegment],
    hint: i64,
    policy: AnchorPolicy,
    domain: AnchorPositionDomain,
) -> Option<FeedAnchor> {
    match policy {
        AnchorPolicy::Playhead | AnchorPolicy::Clip => position_anchor(segments, hint, policy),
        AnchorPolicy::Auto if domain == AnchorPositionDomain::Transport => {
            containing_anchor(segments, hint)
        }
        _ => None,
    }
}

/// The position rule of the forced policies. `Auto` does not fall back to the clip start: a preview
/// or Render As may start outside the clip, and the guess shifted the whole render.
fn position_anchor(
    segments: &[ProjectMapSegment],
    hint: i64,
    policy: AnchorPolicy,
) -> Option<FeedAnchor> {
    let earliest = earliest_anchor(segments);
    let containing = containing_anchor(segments, hint);
    let playhead = matches!(policy, AnchorPolicy::Playhead) && hint >= 0;
    match policy {
        AnchorPolicy::Clip => earliest,
        // Forced playhead: anchor on the playhead even if no segment contains it (that is
        // the switch's only purpose).
        AnchorPolicy::Playhead if playhead => containing.or_else(|| {
            earliest.map(|anchor| FeedAnchor {
                project_zero: hint,
                // Past the clip start: the remainder is the clip's remainder; before it the
                // whole clip is unused (consumed is clamped to 0).
                feed_end: anchor
                    .feed_end
                    .saturating_sub(hint.saturating_sub(anchor.project_zero).max(0)),
                take: anchor.take,
                source: AnchorSource::Playhead,
            })
        }),
        AnchorPolicy::Playhead => containing,
        // `Auto` never gets here with a guess: see `positional_anchor`.
        AnchorPolicy::Auto | AnchorPolicy::Content => None,
    }
}

/// The earliest segment in the project (forced `Clip`).
fn earliest_anchor(segments: &[ProjectMapSegment]) -> Option<FeedAnchor> {
    segments
        .iter()
        .filter(|segment| segment.frames() > 0)
        .min_by_key(|segment| (segment.project_start, segment.take))
        .map(|segment| FeedAnchor {
            project_zero: segment.project_start,
            feed_end: segment.frames(),
            take: segment.take,
            source: AnchorSource::Clip,
        })
}

/// Playhead anchor when the host reading lies in a segment's project window. In the pinned domain
/// it only counts as suppressed and must not become an anchor.
fn containing_anchor(segments: &[ProjectMapSegment], hint: i64) -> Option<FeedAnchor> {
    segments.iter().find_map(|segment| {
        let frames = segment.frames();
        if frames <= 0 {
            return None;
        }
        let project_end = segment.project_end();
        (hint >= segment.project_start && hint < project_end).then_some(FeedAnchor {
            project_zero: hint,
            feed_end: project_end.saturating_sub(hint),
            take: segment.take,
            source: AnchorSource::Playhead,
        })
    })
}
#[cfg(test)]
mod tests;
