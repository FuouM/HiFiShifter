//! Tape-frame to project-frame mapping: translates "which frame was fed" into "which project
//! frame".
//!
//! Audio thread: readers are lock-free (seqlock) with bounded retries.
//!
//! Design notes: docs/backend/hifishifter-capture/project_map.md

use crate::anchor_probe::{self, ProbeBlock, ProbeOutcome, ProbeVerdict, TapeProbe};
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
/// - `Auto` (default): first-block host reading inside the clip's project window => it is the
///   playhead; otherwise fall back to the clip start.
/// - `Playhead`: force the playhead (field comparison).
/// - `Clip`: force the clip start (round-5 behaviour).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AnchorPolicy {
    #[default]
    Auto,
    Playhead,
    Clip,
    /// Accept only the content verdict: pass through rather than guess a position when the
    /// probe is undecided (a no-guess control for diagnosis).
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

/// Which evidence the anchor came from; it must be readable in logs because the evidence and
/// the decision are different things.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorSource {
    /// The position the host reported on the first feed block lies in the clip's project
    /// window => it is the playhead.
    Playhead,
    /// Fell back to the clip start (render / host reading outside the window / forced).
    Clip,
    /// Content verdict: the block was compared point by point with the material and
    /// `project_zero` is the measured position. A separate source because it answers a
    /// different question (identity, not position).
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
    /// Leaf slot of the content locator (see [`crate::anchor_probe`]). Leaf lock: only one
    /// `clone()` inside the lock, all work outside. The audio thread takes it only for blocks
    /// of a stream not yet decided.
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

    /// Project anchor of this feed stream: where feed-domain frame 0 lands in the project.
    ///
    /// `hint` is the position the host reported on **this block** (`projectTimeSamples`).
    /// If it lies inside a segment's project window it is taken as the playhead; otherwise
    /// the earliest clip start is used (see the design notes).
    ///
    /// Returns `None` when a reader collides with the writer or the table is empty; the
    /// caller then passes through instead of guessing.
    pub fn anchor(&self, hint: i64, policy: AnchorPolicy) -> Option<FeedAnchor> {
        self.anchor_probed(hint, policy, None).anchor
    }

    /// Same as [`Self::anchor`], but may answer the position **by content** (see
    /// [`crate::anchor_probe`]). The verdict is returned with the anchor so both log lines
    /// can say why the content check did not decide.
    pub fn anchor_probed(
        &self,
        hint: i64,
        policy: AnchorPolicy,
        block: Option<ProbeBlock<'_>>,
    ) -> AnchorOutcome {
        let Some((segments, len)) = self.read_segments() else {
            return AnchorOutcome::default();
        };
        let segments = &segments[..len];
        // Forced policies (`HFS_CAPTURE_ANCHOR=playhead|clip`) and the off switch
        // (`HFS_CAPTURE_PROBE=off`) use the position rule; the content check must not bypass
        // them or the one-key comparison breaks.
        if matches!(policy, AnchorPolicy::Playhead | AnchorPolicy::Clip)
            || !anchor_probe::probe_enabled()
        {
            return AnchorOutcome {
                anchor: position_anchor(segments, hint, policy),
                probe: None,
            };
        }
        if let (Some(block), Some(probe)) = (block, self.probe_snapshot()) {
            // Two hypotheses first: clip start and host reading (all historical field cases).
            let mut hypotheses = [0_i64; 2];
            let mut count = 0_usize;
            if let Some(earliest) = earliest_segment(segments) {
                hypotheses[count] = earliest.project_start;
                count += 1;
            }
            if hint >= 0 {
                hypotheses[count] = hint;
                count += 1;
            }
            let verdict = anchor_probe::locate(
                &block,
                &probe.envelope,
                probe.samples.left(),
                probe.samples.right(),
                &hypotheses[..count],
            );
            let anchor = if verdict.outcome == ProbeOutcome::Content {
                // Content gave a position but the table has no such segment: fall back to the
                // position rule and return the verdict too (the log shows the contradiction).
                anchor_at(segments, verdict.offset, block.frames_before)
            } else {
                None
            };
            return AnchorOutcome {
                anchor: anchor.or_else(|| position_anchor(segments, hint, policy)),
                probe: Some(verdict),
            };
        }
        AnchorOutcome {
            anchor: position_anchor(segments, hint, policy),
            probe: None,
        }
    }

    /// Publishes (or withdraws) the content locator. Non-audio threads only, and in the
    /// **same** publication as the samples.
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

/// Full result of one anchor solve: the anchor plus the content-probe verdict (both are
/// needed for the two log lines).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnchorOutcome {
    /// `None` = no anchor this round (table empty / being written / silent block undecided).
    pub anchor: Option<FeedAnchor>,
    /// `None` = no content probe ran (forced policy / switch off / no material).
    pub probe: Option<ProbeVerdict>,
}

/// Anchor by the position rule: host reading inside a clip's project window => playhead,
/// otherwise the clip start. Now only the fallback when the content probe is unavailable.
fn position_anchor(
    segments: &[ProjectMapSegment],
    hint: i64,
    policy: AnchorPolicy,
) -> Option<FeedAnchor> {
    let mut earliest: Option<FeedAnchor> = None;
    let mut containing: Option<FeedAnchor> = None;
    for segment in segments {
        let frames = segment.frames();
        if frames <= 0 {
            continue;
        }
        // Earliest segment in the project ("render starts at the clip start"). With several
        // takes it is the only deterministic fallback (table order is write order, not
        // project order).
        if earliest.is_none_or(|current| {
            (segment.project_start, segment.take) < (current.project_zero, current.take)
        }) {
            earliest = Some(FeedAnchor {
                project_zero: segment.project_start,
                feed_end: frames,
                take: segment.take,
                source: AnchorSource::Clip,
            });
        }
        let project_end = segment.project_end();
        if hint >= segment.project_start && hint < project_end && containing.is_none() {
            containing = Some(FeedAnchor {
                project_zero: hint,
                feed_end: project_end.saturating_sub(hint),
                take: segment.take,
                source: AnchorSource::Playhead,
            });
        }
    }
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
        AnchorPolicy::Playhead | AnchorPolicy::Auto => containing.or(earliest),
        // Content-only: pass through rather than guess when the probe is undecided.
        AnchorPolicy::Content => None,
    }
}

/// Earliest segment in the project (used for the probe's "clip start" hypothesis).
fn earliest_segment(segments: &[ProjectMapSegment]) -> Option<&ProjectMapSegment> {
    segments
        .iter()
        .filter(|segment| segment.frames() > 0)
        .min_by_key(|segment| (segment.project_start, segment.take))
}

/// Builds a `FeedAnchor` from "feed frame 0 is project frame `offset`".
///
/// `feed_end` must be the **remaining length of this segment** (`segment.project_end() -
/// offset`): using the whole segment length would keep mapping after the stream leaves the
/// clip, which is much worse than pass-through.
fn anchor_at(
    segments: &[ProjectMapSegment],
    offset: i64,
    frames_before: i64,
) -> Option<FeedAnchor> {
    let here = offset.saturating_add(frames_before);
    let segment = segments
        .iter()
        .find(|segment| here >= segment.project_start && here < segment.project_end())
        .or_else(|| {
            segments
                .iter()
                .find(|segment| offset >= segment.project_start && offset < segment.project_end())
        })?;
    let feed_end = segment.project_end().saturating_sub(offset);
    if feed_end <= 0 {
        return None;
    }
    Some(FeedAnchor {
        project_zero: offset,
        feed_end,
        take: segment.take,
        source: AnchorSource::Content,
    })
}
#[cfg(test)]
mod tests;
