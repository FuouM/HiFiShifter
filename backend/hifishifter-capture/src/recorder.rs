//! Audio-thread capture: writes host playback audio into fixed-length segments by **project
//! position**. No allocation, no blocking, no lock contended with the UI.
//!
//! Design notes: docs/backend/hifishifter-capture/recorder.md

use std::ops::Range;

/// Max "covered runs" reported per capture (see `Recorder::covered_runs`).
pub const MAX_CAPTURE_RUNS: usize = 256;

/**
 * 把任意顺序的区间合并成**升序、互不相交、相邻合并**的列表，最多 `cap` 条。
 *
 * 【为什么是自由函数】它是"跳播之后界面该画几条带子"这件事的全部逻辑，而它要处理的
 * 只是区间，与捕获状态机无关。抽成纯函数之后可以脱离音频线程与段容器单独验证 ——
 * 这正是本项最容易写错的地方（把并集当列表、把相邻当分离）。
 *
 * 合并规则与 `timeline::project` 的"相邻即合并"同口径：`next.start <= cur.end`
 * 就并进去。相邻必须合并，否则一次 40 秒录制（五个 8 秒段）会画成五条紧贴的带子，
 * 接缝处出现抗锯齿缝。
 *
 * 超过 `cap` 时反复合并**最小的间隙**：丢掉的是"这里有一点小空隙"，保留的是
 * "大段没录到"—— 后者才是用户需要看见的信息。
 */
pub fn merge_runs(runs: impl IntoIterator<Item = Range<i64>>, cap: usize) -> Vec<Range<i64>> {
    let mut sorted: Vec<Range<i64>> = runs.into_iter().filter(|run| run.end > run.start).collect();
    sorted.sort_by_key(|run| run.start);
    let mut merged: Vec<Range<i64>> = Vec::with_capacity(sorted.len());
    for run in sorted {
        match merged.last_mut() {
            Some(last) if run.start <= last.end => {
                last.end = last.end.max(run.end);
            }
            _ => merged.push(run),
        }
    }
    while merged.len() > cap.max(1) {
        let Some((index, _)) = merged
            .windows(2)
            .enumerate()
            .map(|(index, pair)| (index, pair[1].start - pair[0].end))
            .min_by_key(|(_, gap)| *gap)
        else {
            break;
        };
        let tail = merged.remove(index + 1);
        merged[index].end = tail.end;
    }
    merged
}

/// Seconds before the single-recording limit at which the warning starts (long enough to
/// finish a phrase, short enough not to be constant noise).
const LIMIT_WARNING_SEC: u64 = 10;

/// De-click length (frames) at a resync seam, about 5.3 ms at 48 kHz. Done on the capture side
/// so processed result and raw tape both hear the same smooth boundary.
const DECLICK_FRAMES: usize = 256;
/// Forward-bridge limit (seconds); beyond it this is a real seek, not a bookkeeping correction.
const MAX_BRIDGE_SEC: u64 = 2;
/// Capacity (entries) of the sealed-segment buffer prepared ahead on the non-audio thread
/// (normally 0-1 are in use; 4 leaves jitter margin).
const SEALED_HEADROOM: usize = 4;

/// Why a segment **ended**; part of the user-visible diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosedReason {
    /// Segment full (a normal split, not an error).
    Full,
    /// Host position jumped (seek / loop rewind / cursor moved while recording).
    Jump,
    NewPass,
    Stopped,
    /// Reached the user's single-recording limit (`CaptureOptions::max_duration_sec`). Must be
    /// an **end** reason: recording really stops. The only abort triggered by a user setting,
    /// hence the only one warned in advance (see [`Capture::limit_warning`]).
    LimitReached,
    BudgetFull,
    /// Spare buffers exhausted (the non-audio thread did not keep up).
    NoSpare,
    RateChanged,
}

impl ClosedReason {
    /// Language-neutral category name; the frontend looks it up in its catalog.
    pub fn as_str(self) -> &'static str {
        match self {
            ClosedReason::Full => "full",
            ClosedReason::Jump => "jump",
            ClosedReason::NewPass => "new_pass",
            ClosedReason::Stopped => "stopped",
            ClosedReason::LimitReached => "limit_reached",
            ClosedReason::BudgetFull => "budget_full",
            ClosedReason::NoSpare => "no_spare",
            ClosedReason::RateChanged => "rate_changed",
        }
    }

    /// Whether the user needs to know (a normal split needs no notice). `LimitReached` counts,
    /// like `NoSpare`: recording stopped by itself and the cause must be attributable.
    pub fn is_notable(self) -> bool {
        !matches!(
            self,
            ClosedReason::Full | ClosedReason::Stopped | ClosedReason::NewPass
        )
    }

    /// Stable code (`0` = none). **Append only, never change.** Explicit (not `as u8`) so that
    /// reordering enum members cannot silently change written numbers.
    pub fn code(self) -> u8 {
        match self {
            ClosedReason::Full => 1,
            ClosedReason::Jump => 2,
            ClosedReason::NewPass => 8,
            ClosedReason::Stopped => 3,
            ClosedReason::LimitReached => 4,
            ClosedReason::BudgetFull => 5,
            ClosedReason::NoSpare => 6,
            ClosedReason::RateChanged => 7,
        }
    }

    /// Inverse of [`Self::code`]; an unknown code returns `None` (never a guess).
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(ClosedReason::Full),
            2 => Some(ClosedReason::Jump),
            8 => Some(ClosedReason::NewPass),
            3 => Some(ClosedReason::Stopped),
            4 => Some(ClosedReason::LimitReached),
            5 => Some(ClosedReason::BudgetFull),
            6 => Some(ClosedReason::NoSpare),
            7 => Some(ClosedReason::RateChanged),
            _ => None,
        }
    }
}

/// Relation between a segment and the previous one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentLoss {
    /// Contiguous with the previous segment (normal).
    None,
    /// A jump from the previous segment: the project time in between was **not recorded**.
    Gap {
        skipped_frames: u64,
    },
    /// The host position went backwards (seek back / loop rewind).
    Backward,
    First,
}

/// One **physically contiguous** stretch of captured audio. Invariant: once sealed,
/// `span().len() == planes[ch].len()` and all planes have equal length. While active, plane
/// length is **capacity** and `filled` is the valid length (truncated at sealing).
#[derive(Debug)]
pub struct Segment {
    /// Start in the project sample domain (the domain of `projectTimeSamples`).
    pub origin: i64,
    pub sample_rate: u32,
    pub planes: Vec<Vec<f32>>,
    pub filled: usize,
    pub loss: SegmentLoss,
    /// Project start of the loop pass this segment belongs to (`None` = not from a loop
    /// rewind). Travels with the segment so projection can group one lap cut into several
    /// segments; it affects projection grouping only, not audio.
    pub loop_start: Option<i64>,
    /// Project end of the loop region (`None` = non-loop / the host gave no end). Paired with
    /// the start because the end is part of region identity; old sidecars without it group by
    /// start and fall back to `max(span.end)` within the group.
    pub loop_end: Option<i64>,
    /// Which transport pass this segment belongs to (diagnostics + new-pass isolation).
    pub pass_id: u64,
    /// Content identity (written by promote on a non-audio thread; the audio thread uses only
    /// `None`). All segments of the same PCM share one id; the analysis cache reuses it across
    /// takes.
    pub source_key: Option<String>,
    /// Per-channel peak (maximum absolute value).
    pub peak: [f32; 2],
    pub closed: ClosedReason,
    /// Frame ranges of this segment that **really hold host samples** (segment-relative,
    /// ascending, disjoint; empty = the whole segment). Only frames copied from a host block are
    /// registered; bridged frames, holes and pre-roll never are, so "we do not have it" falls back
    /// to host audio. Audio thread: a fixed inline array, no `Vec` (no allocation); on overflow
    /// `coverage_overrun` is set and the meaning degrades to "whole segment captured". See the
    /// design notes for the four kinds of zeros this separates from recorded silence.
    pub coverage: [std::ops::Range<usize>; COVERAGE_SLOTS],
    pub coverage_len: usize,
    pub coverage_overrun: bool,
    /// Global budget reservation held by this segment's PCM. It travels with the segment so
    /// dropping a segment returns the budget at once.
    pub _reservation: Option<hifishifter_plugin_core::budget::Reservation>,
}

/// Max coverage ranges per segment (a segment is 8 s and holes come only from dropped blocks
/// and bridging, single digits on normal hosts).
pub const COVERAGE_SLOTS: usize = 8;

/// Keeps only coverage ranges before `limit` (segment-relative frames), trimming in place
/// without allocation. Whenever `filled` shrinks, coverage must shrink with it.
fn retain_before(coverage: &mut [std::ops::Range<usize>], len: &mut usize, limit: usize) {
    let mut write = 0_usize;
    for read in 0..*len {
        let mut range = coverage[read].clone();
        if range.start >= limit {
            continue;
        }
        if range.end > limit {
            range.end = limit;
        }
        coverage[write] = range;
        write += 1;
    }
    *len = write;
}

/// Shifts the coverage table left after `drop` frames were trimmed from the segment head.
fn retain_after(coverage: &mut [std::ops::Range<usize>], len: &mut usize, drop: usize) {
    if drop == 0 {
        return;
    }
    let mut write = 0_usize;
    for read in 0..*len {
        let range = coverage[read].clone();
        let start = range.start.saturating_sub(drop);
        let end = range.end.saturating_sub(drop);
        if end > start {
            coverage[write] = start..end;
            write += 1;
        }
    }
    *len = write;
}

/// Shifts a segment; returns (whether it shifted, frames trimmed).
fn shift_segment(segment: &mut Segment, shift: i64) -> (bool, u64) {
    if shift == 0 {
        return (false, 0);
    }
    let new_origin = segment.origin.saturating_add(shift);
    if new_origin >= 0 {
        segment.origin = new_origin;
        return (true, 0);
    }
    let drop = usize::try_from(new_origin.saturating_neg()).unwrap_or(usize::MAX);
    if drop >= segment.filled {
        let dropped = segment.filled as u64;
        segment.planes.iter_mut().for_each(|plane| {
            let capacity = plane.len();
            plane.clear();
            plane.resize(capacity, 0.0);
        });
        segment.filled = 0;
        segment.origin = 0;
        segment.coverage_len = 0;
        return (true, dropped);
    }
    let keep = segment.filled - drop;
    for plane in segment.planes.iter_mut() {
        let capacity = plane.len();
        plane.copy_within(drop..segment.filled, 0);
        plane.truncate(keep);
        // Restore capacity after trimming the head: the audio thread keeps writing here, and
        // `truncate` keeps capacity but shrinks len, so indexing `filled..` would panic. Pad with
        // zeros so "unwritten frames are zero" still holds.
        plane.resize(capacity, 0.0);
    }
    segment.filled = keep;
    segment.origin = 0;
    retain_after(&mut segment.coverage, &mut segment.coverage_len, drop);
    (true, drop as u64)
}

/// Merges a frame range into the coverage set (adjacent ranges merge). Returns false when the
/// **slots are exhausted**: the caller must mark the segment overrun, not allocate (audio
/// thread).
fn cover_range(
    coverage: &mut [std::ops::Range<usize>],
    len: &mut usize,
    range: std::ops::Range<usize>,
) -> bool {
    if range.is_empty() {
        return true;
    }
    if *len == 0 {
        coverage[0] = range;
        *len = 1;
        return true;
    }
    let last = *len - 1;
    if coverage[last].end == range.start {
        coverage[last].end = range.end;
        return true;
    }
    if *len >= coverage.len() {
        return false;
    }
    coverage[*len] = range;
    *len += 1;
    true
}

/// Makes the **implicit** "empty table = the whole segment is ours" explicit as `0..upto` the
/// first time it is split. Must be called before [`cover_range`]: with `len == 0` that
/// function writes the first range as `coverage[0]`, turning the earlier frames into a hole (this
/// made a 25 ms hole at every take's first block; see the design notes). Every new write
/// site must copy both calls.
fn claim_whole_before(coverage: &mut [std::ops::Range<usize>], len: &mut usize, upto: usize) {
    if *len == 0 && upto > 0 {
        coverage[0] = 0..upto;
        *len = 1;
    }
}

impl Segment {
    /// Project sample range covered by this segment (half-open).
    pub fn span(&self) -> Range<i64> {
        self.origin..self.origin + self.filled as i64
    }

    /// Whether the segment is **entirely** zero (and has no non-finite value). An all-zero
    /// segment merges with neighbouring content in the timeline view instead of forming its own
    /// clip, so "recorded silence" stays distinguishable from "did not record".
    ///
    /// Whether the segment contains non-finite samples. Segments with NaN/Inf must not reach
    /// rendering.
    pub fn has_nonfinite(&self) -> bool {
        self.planes
            .iter()
            .any(|plane| plane.iter().any(|sample| !sample.is_finite()))
    }
}

/// Input view of one audio block (built on the audio thread; borrows the data, so no
/// allocation).
#[derive(Clone, Copy)]
pub struct InputBlock<'a> {
    /// Project position of the block start (`projectTimeSamples`).
    pub start: i64,
    /// Frame count (`num_samples`).
    pub frames: usize,
    /// Sample rate the host reports in `ProcessContext`.
    pub sample_rate: f64,
    /// At most two input planes; `None` = channel missing or flagged silent by the host.
    pub planes: [Option<&'a [f32]>; 2],
    /// Whether the host is playing now (`kPlaying` in `ProcessContext::state`). It must come
    /// with the audio: position, rate, samples and "playing" are properties of the **same
    /// block**, and without the flag standby and recording cannot be told apart.
    pub playing: bool,
}

impl InputBlock<'_> {
    pub fn has_audio(&self) -> bool {
        self.planes.iter().any(|plane| plane.is_some())
    }
}

/// Which VST3 process stream this block belongs to. Not a diagnostic field: the host may switch
/// between `kRealtime` and `kPrefetch` without `setupProcessing` (`ivstaudioprocessor.h:138-143`),
/// and the two differ in position cadence, block size and audibility, so capture and output must
/// keep state per stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessStream {
    /// `kRealtime` (0).
    Realtime,
    /// `kPrefetch` (1).
    Prefetch,
    /// `kOffline` (2).
    Offline,
}

impl ProcessStream {
    /// An unknown mode must fail explicitly, never silently count as realtime.
    pub fn from_mode(mode: i32) -> Option<Self> {
        match mode {
            0 => Some(Self::Realtime),
            1 => Some(Self::Prefetch),
            2 => Some(Self::Offline),
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Realtime => 0,
            Self::Prefetch => 1,
            Self::Offline => 2,
        }
    }

    /// Index of the capture-side preallocated buffer: offline and realtime are mutually
    /// exclusive and share 0.
    fn pending_slot(self) -> usize {
        match self {
            Self::Prefetch => 1,
            Self::Realtime | Self::Offline => 0,
        }
    }

    /// Stable code (append only, diagnostics).
    pub fn code(self) -> u8 {
        match self {
            Self::Realtime => 1,
            Self::Prefetch => 2,
            Self::Offline => 3,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Realtime),
            2 => Some(Self::Prefetch),
            3 => Some(Self::Offline),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Realtime => "realtime",
            Self::Prefetch => "prefetch",
            Self::Offline => "offline",
        }
    }
}

/// Capture's own phase (separate from the Record key and `kPlaying`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapturePhase {
    /// Armed, the host has not played yet.
    #[default]
    Standby,
    Starting,
    Recording,
    Paused,
    Stopped,
}

impl CapturePhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standby => "standby",
            Self::Starting => "starting",
            Self::Recording => "recording",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        }
    }

    pub fn is_recording(self) -> bool {
        matches!(self, Self::Starting | Self::Recording)
    }
}

/// Transport phase of a block relative to the previous block on the same stream. `kPlaying`
/// alone is unreliable (FL sets it while stopped, VEGAS/REAPER set it late), so the criterion is
/// whether the position advances; `Resting` means the same block start was already seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransportPhase {
    /// First block of the stream, or first after a `kPlaying`/`kRecording` rising edge.
    #[default]
    Start,
    /// Block start changed relative to the previous block (advance, back, seek, loop rewind).
    Rolling,
    Resting,
}

impl TransportPhase {
    /// Stable code (append only, diagnostics).
    pub fn code(self) -> u8 {
        match self {
            Self::Start => 1,
            Self::Rolling => 2,
            Self::Resting => 3,
        }
    }
}

/// **Source** of this block's effective project position. Hosts may pin `projectTimeSamples`
/// at the start while feeding consecutive audio; advancing by `frames` per block is then done
/// by `StreamGeometry::note_stream_geometry` (R2) and does not go through this enum. There is
/// no `Carried` tier any more: position produced by our counter is counted separately in
/// `counted_blocks` and the label is always `Project`. It does not take part in coverage
/// decisions (see the design notes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PositionSource {
    /// `projectTimeSamples` (normal path).
    #[default]
    Project,
    /// Project position pinned, `continuousTimeSamples` advancing: anchor by delta.
    Continuous,
    /// Project position pinned, `projectTimeMusic` advancing: anchor by music-time delta.
    Music,
    /// Loop playback: uses the rewinding project position (not continuous).
    Cycle,
    Offline,
    Preview,
}

impl PositionSource {
    pub fn code(self) -> u8 {
        match self {
            Self::Project => 1,
            Self::Continuous => 2,
            Self::Music => 3,
            Self::Cycle => 4,
            // 5 was the removed `Carried`; codes are append-only, so it stays unused.
            Self::Offline => 6,
            Self::Preview => 7,
        }
    }

    /// Language-neutral name (diagnostic lines). Readable because `[capture] ctx` shows raw
    /// host readings and this column says which one was used (`music=16677.1` with
    /// `src=project` means "the host gave it, we did not trust it").
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Continuous => "continuous",
            Self::Music => "music",
            Self::Cycle => "cycle",
            Self::Offline => "offline",
            Self::Preview => "preview",
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Project),
            2 => Some(Self::Continuous),
            3 => Some(Self::Music),
            4 => Some(Self::Cycle),
            6 => Some(Self::Offline),
            7 => Some(Self::Preview),
            _ => None,
        }
    }
}

/// One piece of a host block split at a loop boundary. The SDK lets hosts not cut blocks at
/// the cycle boundary; writing the whole block at its position would leave a dangling tail
/// beyond the loop end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubBlock {
    /// Start of this piece on the project timeline (cycle start after a rewind).
    pub position: i64,
    pub input_offset: usize,
    pub frames: usize,
}

impl SubBlock {
    pub const EMPTY: Self = Self {
        position: 0,
        input_offset: 0,
        frames: 0,
    };
}

/// Split result of one host block (1 or 2 pieces).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockSplit {
    pub parts: [SubBlock; 2],
    pub count: u8,
}

impl Default for BlockSplit {
    fn default() -> Self {
        Self {
            parts: [SubBlock::EMPTY; 2],
            count: 1,
        }
    }
}

impl BlockSplit {
    pub fn whole(position: i64, frames: usize) -> Self {
        Self {
            parts: [
                SubBlock {
                    position,
                    input_offset: 0,
                    frames,
                },
                SubBlock::EMPTY,
            ],
            count: 1,
        }
    }

    pub fn split(first: SubBlock, second: SubBlock) -> Self {
        Self {
            parts: [first, second],
            count: 2,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &SubBlock> {
        self.parts[..self.count.clamp(1, 2) as usize].iter()
    }
}

/// Process-stream context of one audio block (separate from the sample view: `InputBlock`
/// describes only audio).
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct BlockContext {
    pub stream: ProcessStream,
    pub capture_epoch: u64,
    /// Source of this block's effective project position (see [`PositionSource`]). Diagnostic
    /// only: host coordinate vs our own counting are both legal bookkeeping, so it takes no
    /// part in coverage decisions ("did we copy these samples").
    pub position_source: PositionSource,
    /// This block's `kPlaying` (strong evidence used with the samples).
    pub playing: bool,
    /// `ProcessContext::state & kRecording`.
    pub recording: bool,
    pub phase: TransportPhase,
    /// The block where `kPlaying` went from 0 to 1.
    pub playing_rising: bool,
    /// The block where `kRecording` went from 0 to 1.
    pub recording_rising: bool,
    /// This block starts with a loop rewind (its start may equal the previous block's).
    pub cycle_wrap: bool,
    /// Loop start (project sample domain; `None` = host gave no usable cycle metadata).
    pub cycle_start: Option<i64>,
    /// Loop region end (project sample domain; `None` = no usable cycle metadata). Loop
    /// identity is `(loop_start, loop_end)`.
    pub cycle_end: Option<i64>,
    /// This block starts a new pass (rewind, position went back, or a new transport epoch).
    pub new_pass: bool,
    /// Whether this block may advance position / write capture; always false when kPlaying=0
    /// outside the start window.
    pub transport_active: bool,
    /// The bounded start window is still open (kPlaying may lag).
    pub start_window: bool,
    pub epoch: u64,
    pub new_epoch: bool,
    /// Frames the whole take must shift on a domain switch; 0 = not a domain switch.
    pub rebase_frames: i64,
    /// Index of this piece of a loop split (0 = first; only 0 updates candidates / geometry
    /// counters).
    pub part: u8,
    /// Whether the stream recently showed "input content is changing" (audio flowing). While
    /// stopped hosts redeliver the same range (identical content, discard); on a loop rewind the
    /// start returns to the same position but content keeps changing (start a new segment).
    pub advancing: bool,
    /// The host **reported a position that differs from the counter** (`StreamGeometry` R3).
    /// Not a seek but a bookkeeping correction: forward is bridged with silence, backward trims
    /// the over-counted tail; both **continue the same segment**, never cut a clip.
    pub resync: bool,
    /// Max frame difference accepted as a "bookkeeping correction" (frames the counter advanced
    /// in this pass + this block). `0` means the counter never counted (position always from the
    /// host), so any difference is a real seek. The limit is a fact, not a constant.
    pub resync_limit_frames: u64,
    /// Frames of continuous silence before this block (leading silence of the start window).
    /// With the count alone, capture can synthesize equal silence at the segment head and move
    /// the segment start to the playback start.
    pub preceding_silent_frames: u64,
    /// Whether this block's position was advanced by the **counter** (`StreamGeometry` R2, no
    /// new host position). A separate bit, orthogonal to `position_source`: merging them into
    /// one enum gave the `Carried` label that stuck for a whole session.
    pub counted: bool,
    /// This block is "a rising edge long after stopping": silence accumulated earlier belongs
    /// to the stopped period. `preceding_silent_frames` is zeroed here but capture may already
    /// hold a parked leading value, so discarding must be requested explicitly.
    pub discard_pre_roll: bool,
    /// Raw host reading of this block (`projectTimeSamples`). `start` is the effective
    /// position (R2 bookkeeping may have advanced it); a domain switch needs the raw reading to
    /// fix the event start.
    pub raw_start: i64,
    /// This block's position may be published (`HostClock::position_trusted`).
    pub position_trusted: bool,
    /// This block's position is not published yet (`PendingAbsolute`).
    pub publish_deferred: bool,
    /// Discontinuous prefix before this local position to discard after a domain switch (0 =
    /// no trimming).
    pub prune_before: i64,
    pub pass_sequence: u64,
    pub transport_generation: u64,
    pub preview: bool,
}

impl BlockContext {
    /// Constructor for a "realtime block without evidence": only tests use it (production
    /// builds the fields from `ProcessContext`).
    pub fn realtime(flow: bool) -> Self {
        Self {
            stream: ProcessStream::Realtime,
            capture_epoch: 0,
            position_source: PositionSource::Project,
            playing: false,
            recording: false,
            phase: if flow {
                TransportPhase::Rolling
            } else {
                TransportPhase::Start
            },
            playing_rising: false,
            recording_rising: false,
            cycle_wrap: false,
            cycle_start: None,
            cycle_end: None,
            new_pass: false,
            transport_active: flow,
            start_window: flow,
            epoch: 0,
            new_epoch: false,
            rebase_frames: 0,
            part: 0,
            advancing: flow,
            resync: false,
            resync_limit_frames: 0,
            preceding_silent_frames: 0,
            counted: false,
            discard_pre_roll: false,
            raw_start: 0,
            position_trusted: true,
            publish_deferred: false,
            prune_before: 0,
            pass_sequence: 0,
            transport_generation: 0,
            preview: false,
        }
    }
}

/// Minimum consecutive blocks needed for a handover. A lower bound only against single-block
/// interleaving; the real magnitude comes from [`HANDOVER_SEC`] (block length is the host's
/// choice, so a large count would let a silent or wrong stream hold capture too long).
const HANDOVER_BLOCKS: u32 = 2;
/// Continuous feeding time (seconds) needed for a handover; one block can exceed it on
/// long-block hosts.
const HANDOVER_SEC: f64 = 0.12;

/// Candidate state of one process stream (integers only, no allocation).
#[derive(Debug, Clone, Copy, Default)]
struct StreamCandidate {
    seen: bool,
    last_start: i64,
    last_frames: usize,
    last_end: i64,
    contiguous: u32,
    /// Consecutive contiguous frames within this stream (more meaningful than blocks on
    /// long-block hosts).
    contiguous_frames: u32,
    playing_blocks: u32,
    recording_blocks: u32,
    non_silent_blocks: u32,
    /// Blocks / frames where the position really advances (phase not Resting).
    moving_blocks: u32,
    moving_frames: u32,
    non_silent_frames: u32,
    playing_frames: u32,
    recording_frames: u32,
    /// Global block number last seen (diagnostics).
    last_seen_seq: u64,
}

/// Evidence strength of a candidate stream (tie-break of the first election). recording /
/// playing come first: they are the host's direct declaration that the block is real
/// playback/recording; position advance and non-silence are supporting evidence. Tuples compare
/// lexicographically.
fn candidate_evidence(candidate: &StreamCandidate) -> (u8, u32, u32, u32) {
    let tier = if candidate.recording_frames > 0 {
        3
    } else if candidate.playing_frames > 0 {
        2
    } else if candidate.moving_frames > 0 {
        1
    } else {
        0
    };
    (
        tier,
        candidate.moving_frames,
        candidate.non_silent_frames,
        candidate.contiguous_frames,
    )
}

/// Lookbehind buffer of one stream. One per stream because a candidate first block is parked
/// before election and a shared `pending` would let the later stream overwrite the earlier one.
/// Spare buffers are allocated once in `start()`; the audio thread only changes `filled`.
#[derive(Default)]
struct Pending {
    buffer: Option<Segment>,
    ready: bool,
    key: Option<(i64, u32, u32)>,
    /// Which stream this candidate belongs to (offline and realtime share slot 0, so the slot
    /// alone is not enough).
    stream: Option<ProcessStream>,
}

/// Result of one `on_block` (the caller decides the output from it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureOutcome {
    /// Written (possibly sealing a segment).
    Captured,
    SilentInput,
    /// The host gave no usable project position or rate: block **discarded** (writing it would
    /// pollute the timeline).
    NoPosition,
    /// The host is not playing: block **not written**. Standby and paused-after-recording share
    /// this variant (same action); [`Capture::is_started`] tells them apart.
    NotPlaying,
    /// The same stream delivered the **same project range** again: not new material, skipped.
    /// Distinct from `NotPlaying` (the host is playing or prefetching but redelivers one block)
    /// so "why is there duplicate content at the start" can be attributed.
    Repeated,
    RateChanged,
    OutOfSpares,
    LimitReached,
}

/// Capture-side diagnostic snapshot (read by `capture_status` and the diagnostic bundle).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaptureDiagnostics {
    pub preroll_frames_dropped: u64,
    pub pending_stashed: u64,
    pub pending_committed: u64,
    pub pending_discarded: u64,
    pub pending_ready: bool,
    pub pending_available: bool,
    pub gaps: u64,
    pub backwards: u64,
    pub dropouts: u64,
    pub oversized_blocks: u64,
    pub silent_blocks: u64,
    pub spared: usize,
    /// Process stream currently feeding capture (`None` = not elected yet).
    pub elected: Option<ProcessStream>,
    pub stream_switches: u64,
    pub repeated_blocks: u64,
    pub overlapped_frames: u64,
    /// Blocks / frames suppressed because of `Resting`.
    pub resting_blocks: u64,
    pub resting_frames: u64,
    pub overwritten_blocks: u64,
    pub overwritten_frames: u64,
    pub overhang_trimmed_frames: u64,
    pub cycle_splits: u64,
    pub resync_bridged_frames: u64,
    /// Times the start window left **nothing written** and the resync fallback produced the
    /// segment (counted apart from `resync_bridged_frames`); should be 0 since T1, and > 0
    /// means a leak in the park/commit chain (T2 keeps the timeline unbroken).
    pub bridged_window_blocks: u64,
    /// Frames by which leading silence extended the segment head (diagnostic).
    pub pre_roll_frames: u64,
    /// Blocks / frames written while the position was advanced by the **counter**
    /// (`BlockContext::counted`), the I-3 reading: observable evidence of whether the host clock
    /// offset latch works, and the first number to check when "position jumps".
    pub counted_blocks: u64,
    pub counted_frames: u64,
    /// Times the first segment shifted as a whole / total frames shifted (time-base switch).
    /// The only evidence that "the host changed time base" was recognised as misplacement
    /// (`rebases=1 rebased_frames=31568` in logs) and not split into two segments.
    pub rebases: u64,
    pub rebased_frames: u64,
}

/// Capture state machine. **Only the audio thread writes it**; non-audio threads refill spare
/// buffers and collect sealed segments under the lock.
pub struct Capture {
    /// Segment being written; `None` = not started or stopped.
    active: Option<Segment>,
    /// Preallocated spare buffers (refilled by a non-audio thread).
    spares: Vec<Segment>,
    sealed: Vec<Segment>,
    /// End of the previous block's range (continuity criterion).
    expected_next: Option<i64>,
    /// Project sample rate of this capture (fixed by the first block); `0` = undecided.
    sample_rate: u32,
    /// Channel count (fixed by the first block).
    channels: u8,
    /// Capacity of one segment (frames).
    capacity: usize,
    /// Stop reason; `Some` = capture ended, awaiting promote by a non-audio thread.
    stopped: Option<ClosedReason>,
    /// Total project frames written (including silent blocks).
    captured_frames: u64,
    last_position: Option<i64>,
    /// Per-stream candidate first block (one block of lookbehind). Hosts may deliver the first
    /// playback block before `kPlaying` rises (ASIO Guard / anticipative FX / pre-roll):
    /// waiting for `kPlaying` loses it, writing on any position advance would record a seek made
    /// while stopped. Park one block and commit when the next one is **contiguous**. One per
    /// stream (see [`Pending`]).
    pendings: [Pending; 2],
    /// Earliest bookkeeping position parked in the start window (`None` = nothing parked this
    /// round). Kept apart from `pending`, which can be dropped (discontinuity / other stream)
    /// exactly when the resync fallback needs the anchor. Cleared when the first block is
    /// really written (`expected_next` takes over).
    window_anchor: Option<i64>,
    /// Frames parked in the start window and then dropped as discontinuous. Bounds the bridge
    /// by what we really saw instead of `MAX_BRIDGE_SEC` (a real seek would take the same
    /// branch).
    window_pending_frames: u64,
    /// Whether the parked blocks showed "the stream is advancing" (`phase == Rolling`).
    /// Needed to tell two situations apart: the host sitting at the cursor and resending one
    /// block (frames are **not** playback time, never bridge) versus a pinned position with
    /// `Rolling` content (real playback, bridge afterwards). Without it
    /// `the_first_frame_follows_the_host_not_the_button` would bridge the stopped position.
    window_rolled: bool,
    /// Frames of continuous silence before the current block (from `BlockContext`). A field
    /// because `write_block` already has 10 parameters and this is block-level evidence like
    /// `resync`.
    block_preceding_silent: u64,
    /// Source of the current block's effective position (see [`PositionSource`]). A field for
    /// the same reason as `block_preceding_silent` / `block_counted`; all three are set together
    /// in `on_block_with_context`.
    block_position_source: PositionSource,
    /// Whether this block's position was advanced by the **counter** (see
    /// `BlockContext::counted`). Not used in coverage, but the most important thing to separate
    /// in diagnostics: growing `counted_blocks` means the host pins the position;
    /// `counted_frames` equal to frames written means the clock was not lost.
    block_counted: bool,
    /// Leading-silence frames of the first segment of the whole take (consumed once). A
    /// one-shot segment property, not "the value of the block that becomes the head": lookbehind
    /// commits the first block with the **second** block, when `write_block`'s `first_segment`
    /// is always false. Consumed by [`Self::commit_pending`] and the `write_block` fallback;
    /// `take_pre_roll_taken` guarantees it takes effect once.
    take_pre_roll: u64,
    /// Whether leading silence was consumed (or this take is known to have none).
    take_pre_roll_taken: bool,
    /// Total frames by which leading silence extended the head (diagnostic).
    pub pre_roll_frames: u64,
    elected: Option<ProcessStream>,
    /// Per-stream candidate readings (election and handover).
    candidates: [StreamCandidate; 3],
    elected_run: u32,
    /// Blocks from other streams since the current stream (does another stream take over?).
    elected_idle: u32,
    /// Frames fed by other streams since the current stream (handover evidence on long-block
    /// hosts).
    elected_idle_frames: u32,
    /// Consecutive silent blocks of the current stream (takeover when the real input is on
    /// another stream).
    elected_silent_blocks: u32,
    elected_silent_frames: u32,
    /// Global block number (diagnostics only).
    block_seq: u64,
    current_loop_start: Option<i64>,
    /// Loop end of the current pass; with the start it forms the region identity, inherited on
    /// capacity splits.
    current_loop_end: Option<i64>,
    last_written: Option<(i64, usize)>,
    /// Peak of this capture (maximum of the segment peaks).
    peak: [f32; 2],
    /// Whether the host has **already played** at least one block (`false` = standby).
    started: bool,
    /// Current capture phase (see [`CapturePhase`]).
    phase: CapturePhase,
    /// Current transport epoch / pass. A new epoch seals the previous pass and clears
    /// `expected_next`.
    transport_epoch: u64,
    /// Epoch of this capture (used by output arbitration).
    epoch: u64,
    pass_id: u64,
    /// Frames of the latest block (the frontend adapts the band's right edge to it).
    last_block_frames: u32,
    /// Frame limit of one recording (`0` = unlimited).
    max_frames: u64,
    pub gaps: u64,
    pub backwards: u64,
    pub dropouts: u64,
    pub oversized_blocks: u64,
    pub silent_blocks: u64,
    /// Frames clamped away at negative time (host pre-roll); the project timeline starts at 0.
    pub preroll_frames_dropped: u64,
    /// The three lookbehind results (diagnostics).
    pub pending_stashed: u64,
    pub pending_committed: u64,
    pub pending_discarded: u64,
    pub stream_switches: u64,
    pub repeated_blocks: u64,
    pub overlapped_frames: u64,
    /// Blocks / frames suppressed because of `Resting`.
    pub resting_blocks: u64,
    pub resting_frames: u64,
    pub overwritten_blocks: u64,
    pub overwritten_frames: u64,
    pub overhang_trimmed_frames: u64,
    pub cycle_splits: u64,
    pub resync_bridged_frames: u64,
    /// Times the start window left **nothing written** and the resync fallback produced the
    /// segment (counted apart from `resync_bridged_frames`); should be 0 since T1, and > 0
    /// means a leak in the park/commit chain (T2 keeps the timeline unbroken).
    pub bridged_window_blocks: u64,
    /// Blocks / frames written with the position counted by the plugin (see the same field of
    /// `CaptureDiagnostics`).
    pub counted_blocks: u64,
    pub counted_frames: u64,
    /// Times the first segment shifted as a whole / total frames shifted (time-base switch, see
    /// [`Self::rebase_take`]); the only evidence of a recognised host time-base change.
    pub rebases: u64,
    pub rebased_frames: u64,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            active: None,
            spares: Vec::new(),
            sealed: Vec::new(),
            expected_next: None,
            sample_rate: 0,
            channels: 0,
            capacity: 0,
            stopped: None,
            captured_frames: 0,
            last_position: None,
            pendings: Default::default(),
            window_anchor: None,
            window_pending_frames: 0,
            window_rolled: false,
            block_preceding_silent: 0,
            block_position_source: PositionSource::Project,
            block_counted: false,
            take_pre_roll: 0,
            take_pre_roll_taken: false,
            pre_roll_frames: 0,
            elected: None,
            candidates: Default::default(),
            elected_run: 0,
            elected_idle: 0,
            elected_idle_frames: 0,
            elected_silent_blocks: 0,
            elected_silent_frames: 0,
            block_seq: 0,
            current_loop_start: None,
            current_loop_end: None,
            last_written: None,
            peak: [0.0; 2],
            started: false,
            phase: CapturePhase::Standby,
            transport_epoch: 0,
            epoch: 0,
            pass_id: 0,
            last_block_frames: 0,
            max_frames: 0,
            gaps: 0,
            backwards: 0,
            dropouts: 0,
            oversized_blocks: 0,
            silent_blocks: 0,
            preroll_frames_dropped: 0,
            pending_stashed: 0,
            pending_committed: 0,
            pending_discarded: 0,
            stream_switches: 0,
            repeated_blocks: 0,
            overlapped_frames: 0,
            resting_blocks: 0,
            resting_frames: 0,
            overwritten_blocks: 0,
            overwritten_frames: 0,
            overhang_trimmed_frames: 0,
            cycle_splits: 0,
            resync_bridged_frames: 0,
            bridged_window_blocks: 0,
            counted_blocks: 0,
            counted_frames: 0,
            rebases: 0,
            rebased_frames: 0,
        }
    }
}

impl Capture {
    /// Starts a capture (non-audio thread). `capacity_frames`: single-segment capacity;
    /// `spares`: **preallocated** empty spare buffers (planes of capacity length); `pendings`:
    /// per-stream lookbehind buffers (`None` = budget short, that stream's lookbehind is off);
    /// `max_frames`: frame limit of the recording (`0` = unlimited).
    pub fn start(
        &mut self,
        channels: u8,
        capacity_frames: usize,
        mut spares: Vec<Segment>,
        pendings: [Option<Segment>; 2],
        max_frames: u64,
        epoch: u64,
    ) {
        *self = Self {
            epoch,
            spares: std::mem::take(&mut spares),
            pendings: pendings.map(|buffer| Pending {
                buffer,
                ..Pending::default()
            }),
            channels,
            capacity: capacity_frames,
            max_frames,
            ..Self::default()
        };
    }

    /// Whether the host has **already played** at least one block (`false` = standby). The UI
    /// needs it: standby waits for the user, recording waits for time.
    pub fn is_started(&self) -> bool {
        self.started
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Current capture phase (written by the audio thread, read by non-audio threads).
    pub fn phase(&self) -> CapturePhase {
        self.phase
    }

    /// Frames of the latest block (0 = no block yet).
    pub fn last_block_frames(&self) -> u32 {
        self.last_block_frames
    }

    /// Opens a new transport epoch / pass. Seals the active segment and clears all cross-pass
    /// bookkeeping (not just `expected_next`, or the next start would be treated as a
    /// continuation of the previous pass and overwrite its tail); later segments of the same take
    /// are resolved by the timeline's "later wins" rule.
    pub fn begin_transport_pass(&mut self, epoch: u64) {
        if self.transport_epoch == epoch {
            return;
        }
        self.transport_epoch = epoch;
        self.pass_id = self.pass_id.saturating_add(1);
        if let Some(active) = self.active.take() {
            self.sealed.push(seal(active, ClosedReason::NewPass));
        }
        self.expected_next = None;
        self.last_written = None;
        self.window_anchor = None;
        self.window_pending_frames = 0;
        self.window_rolled = false;
        // Clear: a new pass's loop identity comes only from its own metadata / rewind;
        // inheriting would merge two different loop recordings into one region.
        self.current_loop_start = None;
        self.current_loop_end = None;
        // Invalidate the whole batch of previous-pass candidates (their positions belong to
        // the previous pass). Clear only ready/key/stream and keep the preallocated buffers
        // (the audio thread cannot allocate).
        for pending in &mut self.pendings {
            pending.ready = false;
            pending.key = None;
            pending.stream = None;
        }
        self.phase = CapturePhase::Starting;
    }

    /// Less than [`LIMIT_WARNING_SEC`] seconds to the single-recording limit. Warn ahead because
    /// reaching the limit stops recording by itself; only the backend knows how many frames
    /// were captured.
    pub fn limit_warning(&self) -> bool {
        if self.max_frames == 0 || self.sample_rate == 0 {
            return false;
        }
        let remaining = self.max_frames.saturating_sub(self.captured_frames);
        remaining < u64::from(self.sample_rate) * LIMIT_WARNING_SEC
    }

    /// Whether it has ended (awaiting promote).
    pub fn is_stopped(&self) -> bool {
        self.stopped.is_some()
    }

    pub fn stopped_reason(&self) -> Option<ClosedReason> {
        self.stopped
    }

    /// Spare buffers left (the non-audio thread refills by it).
    pub fn spare_count(&self) -> usize {
        self.spares.len()
    }

    pub fn sealed_len(&self) -> usize {
        self.sealed.len()
    }

    /// Project range **already covered** by this capture (union, including the segment being
    /// written). A union, not "first start .. last written": after a seek back or loop rewind
    /// later segments lie earlier and endpoint arithmetic would shrink or flip the band.
    pub fn span(&self) -> Option<Range<i64>> {
        let mut start = i64::MAX;
        let mut end = i64::MIN;
        for segment in self.sealed.iter().chain(self.active.iter()) {
            let segment_start = segment.origin.max(0);
            let segment_end = segment.origin.saturating_add(segment.filled as i64);
            if segment_end <= segment_start {
                continue;
            }
            start = start.min(segment_start);
            end = end.max(segment_end);
        }
        if let Some(position) = self.last_position {
            let position = position.max(0);
            start = start.min(position);
            end = end.max(position);
        }
        (start < end).then_some(start..end)
    }

    /// **List** of covered project ranges (ascending, disjoint, adjacent merged). The union alone
    /// would draw "jump to 30 s and keep recording" as one continuous band. Merged here (segments
    /// are 8 s containers) with the rule of `timeline::project`; capped because it crosses IPC
    /// every 200 ms (above the cap the smallest gaps merge first).
    pub fn covered_runs(&self) -> Vec<Range<i64>> {
        merge_runs(
            self.sealed.iter().chain(self.active.iter()).map(|segment| {
                let start = segment.origin.max(0);
                let end = segment.origin.saturating_add(segment.filled as i64);
                start..end
            }),
            MAX_CAPTURE_RUNS,
        )
    }

    pub fn captured_frames(&self) -> u64 {
        self.captured_frames
    }

    pub fn last_position(&self) -> Option<i64> {
        self.last_position
    }

    /// Resets capture state after promote but keeps the diagnostic counters, so the lookbehind
    /// / pre-roll readings remain available after recording ends.
    pub fn reset_after_promote(&mut self) {
        let diagnostics = self.diagnostics();
        *self = Self {
            // Keep the "which stream fed this recording" reading so the start window can still
            // be diagnosed after stop.
            elected: diagnostics.elected,
            gaps: diagnostics.gaps,
            backwards: diagnostics.backwards,
            dropouts: diagnostics.dropouts,
            oversized_blocks: diagnostics.oversized_blocks,
            silent_blocks: diagnostics.silent_blocks,
            preroll_frames_dropped: diagnostics.preroll_frames_dropped,
            pending_stashed: diagnostics.pending_stashed,
            pending_committed: diagnostics.pending_committed,
            pending_discarded: diagnostics.pending_discarded,
            stream_switches: diagnostics.stream_switches,
            repeated_blocks: diagnostics.repeated_blocks,
            overlapped_frames: diagnostics.overlapped_frames,
            resting_blocks: diagnostics.resting_blocks,
            resting_frames: diagnostics.resting_frames,
            overwritten_blocks: diagnostics.overwritten_blocks,
            overwritten_frames: diagnostics.overwritten_frames,
            overhang_trimmed_frames: diagnostics.overhang_trimmed_frames,
            cycle_splits: diagnostics.cycle_splits,
            resync_bridged_frames: diagnostics.resync_bridged_frames,
            bridged_window_blocks: diagnostics.bridged_window_blocks,
            pre_roll_frames: diagnostics.pre_roll_frames,
            ..Self::default()
        };
    }

    /// Capture-side diagnostic snapshot (non-audio thread).
    pub fn diagnostics(&self) -> CaptureDiagnostics {
        CaptureDiagnostics {
            preroll_frames_dropped: self.preroll_frames_dropped,
            pending_stashed: self.pending_stashed,
            pending_committed: self.pending_committed,
            pending_discarded: self.pending_discarded,
            pending_ready: self.pendings.iter().any(|pending| pending.ready),
            pending_available: self.pendings.iter().any(|pending| pending.buffer.is_some()),
            gaps: self.gaps,
            backwards: self.backwards,
            dropouts: self.dropouts,
            oversized_blocks: self.oversized_blocks,
            silent_blocks: self.silent_blocks,
            spared: self.spares.len(),
            elected: self.elected,
            stream_switches: self.stream_switches,
            repeated_blocks: self.repeated_blocks,
            overlapped_frames: self.overlapped_frames,
            resting_blocks: self.resting_blocks,
            resting_frames: self.resting_frames,
            overwritten_blocks: self.overwritten_blocks,
            overwritten_frames: self.overwritten_frames,
            overhang_trimmed_frames: self.overhang_trimmed_frames,
            cycle_splits: self.cycle_splits,
            resync_bridged_frames: self.resync_bridged_frames,
            bridged_window_blocks: self.bridged_window_blocks,
            pre_roll_frames: self.pre_roll_frames,
            counted_blocks: self.counted_blocks,
            counted_frames: self.counted_frames,
            rebases: self.rebases,
            rebased_frames: self.rebased_frames,
        }
    }

    /// Process stream currently feeding capture (`None` = not elected yet).
    pub fn elected_stream(&self) -> Option<ProcessStream> {
        self.elected
    }

    pub fn peak(&self) -> [f32; 2] {
        self.peak
    }

    /// Project sample rate of this capture (`0` = undecided).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Adds one spare buffer (non-audio thread). Refilled on demand, not reserved up front:
    /// memory follows the real recording length while the audio thread always has one.
    pub fn push_spare(&mut self, spare: Segment) {
        self.spares.push(spare);
    }

    /// Collects sealed segments (non-audio thread). Capacity is restored here:
    /// `mem::take` leaves a **zero-capacity** `Vec`, so the audio thread's next `sealed.push`
    /// would allocate on every segment change.
    pub fn drain_sealed(&mut self) -> Vec<Segment> {
        let taken = std::mem::take(&mut self.sealed);
        self.sealed.reserve(SEALED_HEADROOM);
        taken
    }

    /// Collects all segments: seals the current one plus the sealed ones (promote, non-audio
    /// thread). `pending` is dropped: an unproven candidate must not count as material (a
    /// mistaken press would make a ghost take).
    pub fn finish(&mut self, reason: ClosedReason) -> Vec<Segment> {
        for pending in &mut self.pendings {
            pending.buffer = None;
            pending.ready = false;
            pending.key = None;
            pending.stream = None;
        }
        if let Some(active) = self.active.take() {
            self.sealed.push(seal(active, reason));
        }
        if self.stopped.is_none() {
            self.stopped = Some(reason);
        }
        self.drain_sealed()
    }

    /// Audio-thread entry (compatibility: without block-flow evidence it means "write only when
    /// `kPlaying`"). `#[cfg(test)]`: production uses `on_block_with_context`.
    #[cfg(test)]
    pub fn on_block(&mut self, block: InputBlock<'_>) -> CaptureOutcome {
        self.on_block_with_flow(block, false)
    }

    /// Audio-thread entry with weak evidence of "this block advanced relative to the previous".
    /// `flow` cannot mean "write" directly (a start, or a playhead drag while stopped): park one
    /// block and commit when the next is contiguous (lookbehind).
    #[cfg(test)]
    pub fn on_block_with_flow(&mut self, block: InputBlock<'_>, flow: bool) -> CaptureOutcome {
        self.on_block_with_context(block, BlockContext::realtime(flow))
    }

    /// Audio-thread entry with process-stream and block-flow evidence. This function only clamps
    /// pre-roll, updates **this stream's** candidate and decides election/handover; lookbehind and
    /// writing are in [`Self::capture_elected`], so "which stream feeds" and "how to write" do not
    /// pollute each other.
    pub fn on_block_with_context(
        &mut self,
        block: InputBlock<'_>,
        ctx: BlockContext,
    ) -> CaptureOutcome {
        if self.stopped.is_some() {
            return CaptureOutcome::Captured;
        }
        // Late block of an old epoch: bypass replay / prefetch may bring a previous take's block
        // here; writing it would add material at an old position to the new take's head.
        if ctx.capture_epoch != 0 && self.epoch != 0 && ctx.capture_epoch != self.epoch {
            return CaptureOutcome::NotPlaying;
        }
        self.block_seq = self.block_seq.wrapping_add(1);
        if ctx.new_epoch {
            self.begin_transport_pass(ctx.epoch);
        }
        // Zero-frame blocks are handled separately: "a zero-frame block while playing means
        // start"; it makes no material but moves standby to recording. Negative-time clamping
        // must not swallow that.
        if block.frames == 0 {
            if block.playing {
                self.started = true;
                return CaptureOutcome::Captured;
            }
            return CaptureOutcome::NotPlaying;
        }
        // An invalid position is discarded, not treated as 0: writing at project position 0
        // would pollute the timeline. Discarding loses one block and is counted.
        let Some(rate) = normalize_rate(block.sample_rate) else {
            self.dropouts = self.dropouts.saturating_add(1);
            return CaptureOutcome::NoPosition;
        };
        // Negative time must be clamped here: `projectTimeSamples < 0` is host pre-roll (Cubase
        // ASIO Guard / PDC). The project timeline starts at 0, and a negative clip start would
        // shift the whole content by the pre-roll on the render side. Clamping, with the source
        // offset skipping the same frames, is the only correct alignment.
        let skip = block.start.saturating_neg().min(block.frames as i64).max(0) as usize;
        let start = block.start.saturating_add(skip as i64);
        let frames = block.frames - skip;
        if skip > 0 {
            self.preroll_frames_dropped = self.preroll_frames_dropped.saturating_add(skip as u64);
        }
        if frames == 0 {
            // Entirely before project 0: nothing audible, and state does not advance to
            // "recording".
            return CaptureOutcome::NotPlaying;
        }

        let audible = block_has_signal(&block, skip, frames);
        let ctx = BlockContext {
            playing: block.playing,
            transport_active: ctx.transport_active || block.playing,
            start_window: ctx.start_window || block.playing,
            ..ctx
        };
        // Leading-silence evidence must land on Capture here: the pre-election
        // `stash_if_needed` also parks the first block and does not pass `capture_elected`.
        self.block_preceding_silent = ctx.preceding_silent_frames;
        self.block_position_source = ctx.position_source;
        self.block_counted = ctx.counted;
        // Rising edge long after stopping: any parked leading value belongs to stopped time and
        // is voided.
        if ctx.discard_pre_roll && !self.take_pre_roll_taken {
            self.take_pre_roll = 0;
        }
        // Loop-pass metadata: note the cycle start when a new lap begins; capacity splits of the
        // same pass inherit it. Without cycle metadata it stays `None` (projection groups by
        // equal start implicitly).
        if ctx.part > 0 {
            // The second piece of a loop split inherits the first piece's region identity; the
            // host need not repeat metadata for it.
            if ctx.cycle_start.is_some() {
                self.current_loop_start = ctx.cycle_start;
            }
            if ctx.cycle_end.is_some() {
                self.current_loop_end = ctx.cycle_end;
            }
        } else if ctx.new_pass || self.active.is_none() || ctx.cycle_wrap {
            // A new lap follows this block's host metadata; without it both are `None` and
            // `write_block`'s rewind inference fills them (see
            // `note_loop_identity_from_backward_jump`).
            self.current_loop_start = ctx.cycle_start;
            self.current_loop_end = ctx.cycle_end;
        }
        // kPlaying=0 outside the bounded start window: the position must freeze and not one
        // sample is written (the shared gate against "cursor keeps moving after stop" and
        // "repeated starts chained into the previous pass").
        if !ctx.transport_active {
            if self.started {
                self.phase = CapturePhase::Paused;
            } else {
                self.phase = CapturePhase::Standby;
                // Lookbehind still works: when kPlaying lags, park the first block and let the
                // next contiguous block prove "this is really playing". Parking writes no
                // material and does not advance position.
                self.stash_if_needed(ctx.stream, &block, start, frames, skip, rate);
                if ctx.phase == TransportPhase::Rolling {
                    self.window_rolled = true;
                }
            }
            return CaptureOutcome::NotPlaying;
        }
        if self.phase == CapturePhase::Standby || self.phase == CapturePhase::Paused {
            self.phase = CapturePhase::Starting;
        }
        self.phase = CapturePhase::Recording;
        self.last_block_frames = u32::try_from(block.frames).unwrap_or(u32::MAX);
        // Stop `Resting` before candidate/election/write: a repeated block start is neither new
        // material nor evidence for another stream. Exception: a rising edge (the real first
        // block may have the same geometry as the stopped block).
        if ctx.phase == TransportPhase::Resting && !ctx.playing_rising && !ctx.recording_rising {
            self.resting_blocks = self.resting_blocks.saturating_add(1);
            self.resting_frames = self.resting_frames.saturating_add(frames as u64);
            return CaptureOutcome::NotPlaying;
        }
        if ctx.part > 0 {
            // The second piece of a loop split reuses the first piece's stream; no repeated
            // candidate / handover counting.
            if self.elected == Some(ctx.stream) {
                return self.capture_elected(
                    ctx.stream,
                    &block,
                    BlockGeometry {
                        start,
                        frames,
                        skip,
                        rate,
                    },
                    BlockEvidence {
                        flow: true,
                        rising: ctx.playing_rising || ctx.recording_rising,
                        part: ctx.part,
                        advancing: ctx.advancing,
                        resync: false,
                        resync_limit_frames: 0,
                        // The second piece is not a start point: leading silence / pinned
                        // correction belong to the first piece only.
                        preceding_silent_frames: 0,
                        counted: false,
                        transport_active: ctx.transport_active,
                        start_window: ctx.start_window,
                        epoch: ctx.epoch,
                        new_epoch: false,
                        rebase_frames: 0,
                        prune_before: 0,
                    },
                );
            }
            return CaptureOutcome::NotPlaying;
        }
        self.note_candidate(ctx, start, frames, audible);

        match self.elected {
            Some(elected) if elected == ctx.stream => {
                self.elected_idle = 0;
                self.elected_idle_frames = 0;
                self.elected_run = self.elected_run.saturating_add(1);
                if audible {
                    self.elected_silent_blocks = 0;
                    self.elected_silent_frames = 0;
                } else {
                    self.elected_silent_blocks = self.elected_silent_blocks.saturating_add(1);
                    self.elected_silent_frames = self
                        .elected_silent_frames
                        .saturating_add(u32::try_from(frames).unwrap_or(u32::MAX));
                }
            }
            Some(_) => {
                self.elected_idle = self.elected_idle.saturating_add(1);
                self.elected_idle_frames = self
                    .elected_idle_frames
                    .saturating_add(u32::try_from(frames).unwrap_or(u32::MAX));
                if !self.should_handover(ctx, rate) {
                    // A block of a non-feeding stream only updates the candidate; its own
                    // pending is kept for a later handover.
                    self.stash_if_needed(ctx.stream, &block, start, frames, skip, rate);
                    return CaptureOutcome::NotPlaying;
                }
                self.switch_to(ctx.stream, start, frames, rate);
            }
            None => {
                if !self.try_elect(ctx.stream) {
                    // Park before election too: the first block's lookbehind is what lets the
                    // next block commit it.
                    self.stash_if_needed(ctx.stream, &block, start, frames, skip, rate);
                    return CaptureOutcome::NotPlaying;
                }
            }
        }

        self.capture_elected(
            ctx.stream,
            &block,
            BlockGeometry {
                start,
                frames,
                skip,
                rate,
            },
            BlockEvidence {
                flow: ctx.phase == TransportPhase::Rolling,
                rising: ctx.playing_rising || ctx.recording_rising,
                part: ctx.part,
                advancing: ctx.advancing,
                resync: ctx.resync,
                resync_limit_frames: ctx.resync_limit_frames,
                preceding_silent_frames: ctx.preceding_silent_frames,
                counted: ctx.counted,
                transport_active: ctx.transport_active,
                start_window: ctx.start_window,
                epoch: ctx.epoch,
                new_epoch: ctx.new_epoch,
                rebase_frames: ctx.rebase_frames,
                prune_before: ctx.prune_before,
            },
        )
    }

    /// Updates **this stream's** candidate readings; never compared with another stream.
    fn note_candidate(&mut self, ctx: BlockContext, start: i64, frames: usize, audible: bool) {
        let frames32 = u32::try_from(frames).unwrap_or(u32::MAX);
        let candidate = &mut self.candidates[ctx.stream.index()];
        if candidate.seen && candidate.last_end == start {
            candidate.contiguous = candidate.contiguous.saturating_add(1);
            candidate.contiguous_frames = candidate.contiguous_frames.saturating_add(frames32);
        } else {
            candidate.contiguous = 1;
            candidate.contiguous_frames = frames32;
        }
        candidate.seen = true;
        candidate.last_start = start;
        candidate.last_frames = frames;
        candidate.last_end = start.saturating_add(frames as i64);
        if ctx.playing {
            candidate.playing_blocks = candidate.playing_blocks.saturating_add(1);
            candidate.playing_frames = candidate.playing_frames.saturating_add(frames32);
        }
        if ctx.recording {
            candidate.recording_blocks = candidate.recording_blocks.saturating_add(1);
            candidate.recording_frames = candidate.recording_frames.saturating_add(frames32);
        }
        if ctx.phase != TransportPhase::Resting {
            candidate.moving_blocks = candidate.moving_blocks.saturating_add(1);
            candidate.moving_frames = candidate.moving_frames.saturating_add(frames32);
        }
        if audible {
            candidate.non_silent_blocks = candidate.non_silent_blocks.saturating_add(1);
            candidate.non_silent_frames = candidate.non_silent_frames.saturating_add(frames32);
        }
        candidate.last_seen_seq = self.block_seq;
    }

    /// First election; returns whether a stream was elected. Evidence order, strongest first:
    /// offline (explicit), recording, playing, position really advancing, non-silent.
    /// Non-silence alone cannot win: a real silent performance must still be recordable.
    fn try_elect(&mut self, stream: ProcessStream) -> bool {
        if stream == ProcessStream::Offline {
            self.elect(stream);
            return true;
        }
        let candidate = self.candidates[stream.index()];
        let viable = candidate.playing_blocks > 0
            || candidate.recording_blocks > 0
            || candidate.contiguous >= 2;
        if !viable {
            return false;
        }
        let mine = candidate_evidence(&candidate);
        let better = self.candidates.iter().enumerate().any(|(index, other)| {
            index != stream.index()
                && other.seen
                && other.contiguous >= 2
                && candidate_evidence(other) > mine
        });
        if better {
            return false;
        }
        self.elect(stream);
        true
    }

    fn elect(&mut self, stream: ProcessStream) {
        self.elected = Some(stream);
        self.elected_run = 1;
        self.elected_idle = 0;
        self.elected_idle_frames = 0;
        self.elected_silent_blocks = 0;
        self.elected_silent_frames = 0;
    }

    /// Whether another stream has already provided sustained evidence to take over.
    fn should_handover(&self, ctx: BlockContext, rate: u32) -> bool {
        if ctx.stream == ProcessStream::Offline {
            return true;
        }
        let candidate = self.candidates[ctx.stream.index()];
        let frames_needed = ((rate as f64) * HANDOVER_SEC)
            .round()
            .clamp(1.0, u32::MAX as f64) as u32;
        // `kRecording` is strong evidence (the real input is on the realtime path; taking over
        // late loses the first recorded block). Other evidence needs a block-count floor plus a
        // frame threshold so long-block hosts do not wait seconds by block count.
        ctx.recording
            || (ctx.playing
                && candidate.contiguous >= HANDOVER_BLOCKS
                && candidate.contiguous_frames >= frames_needed)
            || (self.elected_idle >= HANDOVER_BLOCKS
                && self.elected_idle_frames >= frames_needed
                && candidate.contiguous >= HANDOVER_BLOCKS
                && candidate.contiguous_frames >= frames_needed)
            || (self.elected_silent_blocks >= HANDOVER_BLOCKS
                && self.elected_silent_frames >= frames_needed
                && candidate.non_silent_blocks >= HANDOVER_BLOCKS
                && candidate.non_silent_frames >= frames_needed
                && candidate.contiguous >= HANDOVER_BLOCKS)
    }

    /// Switches the feeding stream to `next`. Four rules: (1) a new stream continuing the
    /// current timeline does **not** seal (one playback pass must not split on a stream switch);
    /// (2) only a real jump seals; (3) the first block the new stream parked before election is
    /// committed when contiguous / half-overlapping with the current block; (4) other streams'
    /// candidates are all discarded.
    fn switch_to(&mut self, next: ProcessStream, start: i64, frames: usize, rate: u32) {
        let continues = match (
            self.active.as_ref().map(|active| active.origin),
            self.expected_next,
        ) {
            (Some(origin), Some(end)) => start >= origin && start <= end,
            _ => false,
        };
        for stream in [
            ProcessStream::Realtime,
            ProcessStream::Prefetch,
            ProcessStream::Offline,
        ] {
            if stream != next {
                self.discard_pending(stream);
            }
        }
        if continues {
            // The new stream covers a range active already wrote (or joins exactly at its end):
            // the same pass. `pending` only overlaps active; dropping it is safer than writing
            // the duplicate content again.
            self.discard_pending(next);
            self.elected = Some(next);
            self.elected_run = 1;
            self.elected_idle = 0;
            self.elected_idle_frames = 0;
            self.elected_silent_blocks = 0;
            self.elected_silent_frames = 0;
            self.stream_switches = self.stream_switches.saturating_add(1);
            return;
        }
        let slot = next.pending_slot();
        let commit = self.pendings[slot].ready
            && self.pendings[slot].stream == Some(next)
            && self.pendings[slot].buffer.as_ref().is_some_and(|pending| {
                let end = pending.origin.saturating_add(pending.filled as i64);
                pending.sample_rate == rate
                    && (self.sample_rate == 0 || self.sample_rate == pending.sample_rate)
                    && (end == start || (start < end && start + frames as i64 > pending.origin))
            });
        if let Some(active) = self.active.take() {
            self.sealed.push(seal(active, ClosedReason::Jump));
        }
        self.expected_next = None;
        self.last_written = None;
        if commit {
            let _ = self.commit_pending(next);
        } else {
            self.discard_pending(next);
        }
        self.elected = Some(next);
        self.elected_run = 1;
        self.elected_idle = 0;
        self.elected_idle_frames = 0;
        self.elected_silent_blocks = 0;
        self.elected_silent_frames = 0;
        self.stream_switches = self.stream_switches.saturating_add(1);
    }

    /// Parks a candidate first block before election; when the same stream already has a
    /// contiguous candidate the earliest block is kept.
    fn stash_if_needed(
        &mut self,
        stream: ProcessStream,
        block: &InputBlock<'_>,
        start: i64,
        frames: usize,
        skip: usize,
        rate: u32,
    ) {
        if self.started {
            return;
        }
        if self.pending_ready_for(stream) {
            if self.pending_is_contiguous(stream, start, rate) {
                // The first block already proved to be the start of this continuous playback;
                // later blocks must not overwrite it.
                return;
            }
            self.discard_pending(stream);
        }
        self.stash_pending(stream, block, start, frames, skip, rate);
    }

    /// Lookbehind + write decision on the elected stream. Geometry and evidence are separate
    /// parameters because `start`/`frames`/`skip`/`rate` always travel together, as do the
    /// fields of `BlockEvidence`; adding one evidence field then needs no signature change at
    /// four call sites.
    fn capture_elected(
        &mut self,
        stream: ProcessStream,
        block: &InputBlock<'_>,
        geometry: BlockGeometry,
        evidence: BlockEvidence,
    ) -> CaptureOutcome {
        let BlockGeometry {
            start,
            frames,
            skip,
            rate,
        } = geometry;
        let BlockEvidence {
            flow,
            rising,
            part,
            advancing,
            resync,
            resync_limit_frames,
            preceding_silent_frames,
            counted,
            transport_active,
            start_window,
            epoch,
            new_epoch,
            rebase_frames,
            prune_before,
        } = evidence;
        self.block_preceding_silent = preceding_silent_frames;
        self.block_counted = counted;
        let _ = (start_window, epoch, new_epoch);
        if !transport_active {
            return CaptureOutcome::NotPlaying;
        }
        // Time-base switch: shift the whole take to the new domain. Must precede the
        // `expected_next` continuity test, or a domain switch would read as a huge Gap/Backward
        // and split into two segments.
        if part == 0 && rebase_frames != 0 {
            let _ = self.rebase_take(rebase_frames);
            // Must be atomic with the rebase: shifting without trimming would leave the
            // absolute-domain pre-roll at the take head as a false prefix (field case: a 0.68 s
            // + 67.7 ms hole).
            if prune_before > 0 {
                self.prune_before(prune_before);
            }
            self.phase = CapturePhase::Recording;
        } else if part == 0 && prune_before > 0 {
            self.prune_before(prune_before);
        }
        // Take the max, do not overwrite: the content block reads the full span of silence
        // before it and the next contiguous block reads 0; overwriting would erase the observed
        // span. Non-decreasing also keeps a "rising edge long after stop" (upper layer passes 0)
        // from being polluted by the old value.
        if !self.take_pre_roll_taken && self.last_written.is_none() && self.active.is_none() {
            self.take_pre_roll = self.take_pre_roll.max(preceding_silent_frames);
        }
        // Transport session authorised (kPlaying, offline pass or bounded start window): start
        // directly; if `pending` is contiguous, commit that block first.
        if transport_active {
            if self.pending_ready_for(stream) {
                if self.pending_is_contiguous(stream, start, rate) {
                    let _ = self.commit_pending(stream);
                } else {
                    self.discard_pending(stream);
                }
            }
            self.started = true;
            return self.write_block(
                block,
                start,
                frames,
                skip,
                rate,
                rising,
                part,
                advancing,
                resync,
                resync_limit_frames,
            );
        }

        // Weak evidence: the position stream is advancing. Park the first block, commit when the
        // second is contiguous.
        if flow {
            if self.pending_ready_for(stream) {
                if self.pending_is_contiguous(stream, start, rate) {
                    if self.commit_pending(stream) {
                        return self.write_block(
                            block,
                            start,
                            frames,
                            skip,
                            rate,
                            rising,
                            part,
                            advancing,
                            resync,
                            resync_limit_frames,
                        );
                    }
                } else {
                    self.discard_pending(stream);
                }
            }
            if !self.started {
                self.stash_pending(stream, block, start, frames, skip, rate);
                // From the weak-evidence branch: phase is Rolling, so the host really feeds
                // time-adjacent audio. Only such parking may be bridged afterwards.
                self.window_rolled = true;
                return CaptureOutcome::NotPlaying;
            }
            // After recording has started, only a lagging continuation of the previous block is
            // written; a seek block while stopped is not. `expected_next == None` is the first
            // block after a stream handover: no end to compare, write directly.
            if self.expected_next.is_none() || self.expected_next == Some(start) {
                return self.write_block(
                    block,
                    start,
                    frames,
                    skip,
                    rate,
                    rising,
                    part,
                    advancing,
                    resync,
                    resync_limit_frames,
                );
            }
            return CaptureOutcome::NotPlaying;
        }

        // No playing flag and no position advance: either a pinned stopped block or a
        // "same head, same length" first block of playback. Park it; the next contiguous block
        // commits it through the branch above.
        if self.started && self.expected_next.is_none() {
            // Just handed over: the new stream's first block has no end to compare; write it even
            // without flow.
            return self.write_block(
                block,
                start,
                frames,
                skip,
                rate,
                rising,
                part,
                advancing,
                resync,
                resync_limit_frames,
            );
        }
        if !self.started {
            self.stash_pending(stream, block, start, frames, skip, rate);
        }
        CaptureOutcome::NotPlaying
    }

    fn pending_slot_ready(&self, slot: usize, stream: ProcessStream) -> bool {
        let pending = &self.pendings[slot];
        pending.ready && pending.stream == Some(stream)
    }

    fn pending_ready_for(&self, stream: ProcessStream) -> bool {
        self.pending_slot_ready(stream.pending_slot(), stream)
    }

    fn pending_is_contiguous(&self, stream: ProcessStream, start: i64, rate: u32) -> bool {
        let pending = &self.pendings[stream.pending_slot()];
        pending.ready
            && pending.stream == Some(stream)
            && pending.buffer.as_ref().is_some_and(|pending| {
                pending.sample_rate == rate
                    && pending.origin.saturating_add(pending.filled as i64) == start
            })
    }

    fn take_pending(&mut self, stream: ProcessStream) -> Option<Segment> {
        let pending = &mut self.pendings[stream.pending_slot()];
        if !pending.ready || pending.stream != Some(stream) {
            return None;
        }
        pending.ready = false;
        pending.key = None;
        pending.stream = None;
        pending.buffer.take()
    }

    /// Writes a block as some stream's pending (copy only, does not change "has started").
    fn stash_pending(
        &mut self,
        stream: ProcessStream,
        block: &InputBlock<'_>,
        start: i64,
        frames: usize,
        skip: usize,
        rate: u32,
    ) {
        let slot = stream.pending_slot();
        // Leading-silence evidence travels with the **parked block** (the future segment head;
        // the committing block reads 0). Non-decreasing so later blocks cannot overwrite the
        // observed span.
        if !self.take_pre_roll_taken && self.last_written.is_none() && self.active.is_none() {
            self.take_pre_roll = self.take_pre_roll.max(self.block_preceding_silent);
        }
        // The slot may be held by another stream (offline and realtime share slot 0): clear it
        // so its content does not pose as this stream's candidate.
        if self.pendings[slot].ready && self.pendings[slot].stream != Some(stream) {
            self.pendings[slot].ready = false;
            self.pendings[slot].key = None;
            self.pendings[slot].stream = None;
            self.pending_discarded = self.pending_discarded.saturating_add(1);
        }
        let capacity = self.capacity;
        let Some(pending) = self.pendings[slot].buffer.as_mut() else {
            return;
        };
        let writable = frames
            .min(capacity)
            .min(pending.planes.first().map_or(0, Vec::len));
        if writable == 0 {
            return;
        }
        let key = (start, writable as u32, rate);
        if self.pendings[slot].key == Some(key) && pending.filled == writable {
            // The host sits at one cursor and resends the same block: content and length are
            // unchanged, no need to recopy.
            return;
        }
        pending.origin = start;
        pending.sample_rate = rate;
        pending.pass_id = self.pass_id;
        pending.filled = writable;
        pending.loss = SegmentLoss::First;
        pending.closed = ClosedReason::Full;
        pending.peak = [0.0; 2];
        // Copied frames are "ours", the same rule as `write_block`: only samples really copied
        // from the host count as recorded. Register coverage here too, or `commit_pending`
        // yields `coverage_len == 0` and the next `cover_range` turns the first block into a hole.
        let transcribed = block
            .planes
            .iter()
            .any(|plane| plane.is_some_and(|plane| plane.len() >= skip.saturating_add(writable)));
        for (channel, plane) in pending.planes.iter_mut().enumerate() {
            let target = &mut plane[..writable];
            match block.planes.get(channel).copied().flatten() {
                Some(source) if source.len() >= skip + writable => {
                    target.copy_from_slice(&source[skip..skip + writable]);
                }
                _ => target.fill(0.0),
            }
            let peak = target.iter().fold(0.0_f32, |acc, value| {
                if value.is_finite() {
                    acc.max(value.abs())
                } else {
                    acc
                }
            });
            pending.peak[channel] = peak;
        }
        if transcribed
            && !cover_range(
                &mut pending.coverage,
                &mut pending.coverage_len,
                0..writable,
            )
        {
            pending.coverage_overrun = true;
        }
        self.pendings[slot].key = Some(key);
        self.pendings[slot].ready = true;
        // Start-window anchor: keep the bookkeeping position of the **earliest** block (see the
        // field docs).
        self.window_anchor = Some(match self.window_anchor {
            Some(previous) => previous.min(start),
            None => start,
        });
        self.pendings[slot].stream = Some(stream);
        self.pending_stashed = self.pending_stashed.saturating_add(1);
        // Frames parked are the span "seen but not yet written"; the fallback bridge limit
        // reads it.
        self.window_pending_frames = self.window_pending_frames.saturating_add(writable as u64);
    }

    /// Promotes a stream's pending to active; the next block's continuity starts from its end.
    /// Returns whether it committed. A sample-rate mismatch is discarded and left to
    /// `write_block`'s `RateChanged` instead of joining two rates into one segment.
    fn commit_pending(&mut self, stream: ProcessStream) -> bool {
        let Some(mut pending) = self.take_pending(stream) else {
            return false;
        };
        if self.sample_rate != 0 && self.sample_rate != pending.sample_rate {
            self.pending_discarded = self.pending_discarded.saturating_add(1);
            return false;
        }
        pending.loop_start = self.current_loop_start;
        pending.loop_end = self.current_loop_end;
        self.sample_rate = pending.sample_rate;
        self.channels = pending.planes.len().clamp(1, 2) as u8;
        // Compute the bookkeeping end from the **content** first: leading silence does not
        // advance playback bookkeeping; `expected_next` / `captured_frames` / `last_written`
        // must stay in the content domain or continuity and redelivery tests shift.
        let content_origin = pending.origin;
        let content_frames = pending.filled;
        // The first segment of the take gets its leading-silence evidence here (commit is the
        // moment the first segment is created; see `take_pre_roll`). T15: leading silence is
        // only **recorded**, never **prepended**: prepending zeros would extend coverage before
        // the playback start with pure zeros that render at full weight over host audio (music
        // disappears, 0.4 s silence, a click). The segment keeps starting at the content start
        // and host audio plays outside coverage. `take_pre_roll` stays a diagnostic reading
        // (`pre_roll_frames`) and no longer changes geometry.
        if !self.take_pre_roll_taken {
            self.pre_roll_frames = self.pre_roll_frames.saturating_add(self.take_pre_roll);
            self.take_pre_roll = 0;
            self.take_pre_roll_taken = true;
        }
        self.expected_next = Some(content_origin.saturating_add(content_frames as i64));
        self.captured_frames = self.captured_frames.saturating_add(content_frames as u64);
        self.last_position = self.expected_next;
        self.peak[0] = self.peak[0].max(pending.peak[0]);
        self.peak[1] = self.peak[1].max(pending.peak[1]);
        self.last_written = Some((content_origin, content_frames));
        self.active = Some(pending);
        self.started = true;
        // First block written: window anchor and parked span are no longer needed (see
        // `begin_segment_at`).
        self.window_anchor = None;
        self.window_pending_frames = 0;
        self.window_rolled = false;
        self.pending_committed = self.pending_committed.saturating_add(1);
        true
    }

    /// Discards a stream's pending (audio thread only, on state switches).
    fn discard_pending(&mut self, stream: ProcessStream) {
        let pending = &mut self.pendings[stream.pending_slot()];
        if pending.ready && pending.stream == Some(stream) {
            pending.ready = false;
            pending.key = None;
            pending.stream = None;
            self.pending_discarded = self.pending_discarded.saturating_add(1);
        }
    }

    /// Overwrites a range of the active segment that was **already written** with this block's
    /// samples. Needed because while stopped / in pre-roll the host may send a same-geometry
    /// block that was written as material, then a same-geometry different-content first block at
    /// the real start; geometry de-duplication would drop the real one, so on a rising edge it is
    /// overwritten. Does not change `captured_frames` or `expected_next`. The target must lie
    /// fully inside the active written range; a sealed segment returns false (the caller
    /// degrades to Repeated).
    fn overwrite_range(
        &mut self,
        start: i64,
        frames: usize,
        block: &InputBlock<'_>,
        skip: usize,
    ) -> bool {
        if frames == 0 {
            return false;
        }
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        let origin = active.origin;
        if start < origin {
            return false;
        }
        let Ok(offset) = usize::try_from(start - origin) else {
            return false;
        };
        let Some(end) = offset.checked_add(frames) else {
            return false;
        };
        if end > active.filled {
            return false;
        }
        // T1: an overwrite is also "samples really copied": the range becomes real recorded
        // content and must merge into coverage.
        let transcribed = block
            .planes
            .iter()
            .any(|plane| plane.is_some_and(|plane| plane.len() >= skip.saturating_add(frames)));
        for (channel, plane) in active.planes.iter_mut().enumerate() {
            let target = &mut plane[offset..end];
            match block.planes.get(channel).copied().flatten() {
                Some(source) if source.len() >= skip.saturating_add(frames) => {
                    target.copy_from_slice(&source[skip..skip + frames]);
                }
                _ => target.fill(0.0),
            }
        }
        if transcribed {
            // Convert the sentinel first: `len == 0` means "whole segment captured", and a bare
            // `cover_range` would turn `0..offset` into a hole.
            claim_whole_before(&mut active.coverage, &mut active.coverage_len, offset);
            if !cover_range(&mut active.coverage, &mut active.coverage_len, offset..end) {
                active.coverage_overrun = true;
            }
        }
        // The peak serves the UI only; recompute it conservatively over the whole segment.
        for (channel, plane) in active.planes.iter().enumerate() {
            let peak = plane[..active.filled].iter().fold(0.0_f32, |acc, value| {
                if value.is_finite() {
                    acc.max(value.abs())
                } else {
                    acc
                }
            });
            active.peak[channel.min(1)] = peak;
        }
        let peak = active.peak;
        self.peak[0] = self.peak[0].max(peak[0]);
        self.peak[1] = self.peak[1].max(peak[1]);
        true
    }

    /// Whether this block's start lies inside the current loop region `[loop_start, loop_end)`.
    fn position_inside_current_loop(&self, start: i64) -> bool {
        match (self.current_loop_start, self.current_loop_end) {
            (Some(loop_start), Some(loop_end)) => start >= loop_start && start < loop_end,
            _ => false,
        }
    }

    /// Infers the loop region without cycle metadata from "rewound to an existing segment's
    /// start". Only `origin == start` counts: a loop rewind returns to the **start of the lap**;
    /// a jump to the middle is a user seek. The region is the real recorded geometry
    /// `[origin, span().end)`, not a guessed loop length.
    fn note_loop_identity_from_backward_jump(&mut self, start: i64) {
        let covering = self
            .sealed
            .iter()
            .chain(self.active.iter())
            .find(|segment| segment.origin == start && segment.span().end > start)
            .map(|segment| (segment.origin, segment.span().end));
        if let Some((loop_start, loop_end)) = covering {
            self.current_loop_start = Some(loop_start);
            self.current_loop_end = Some(loop_end);
        }
    }

    /// Trims the active segment's "dangling tail" on a rewind / backward jump. Trimming starts
    /// only from the **start of the last written block** (earlier blocks are valid content of the
    /// previous lap); the cost is at most one block of valid audio before the rewind point, and
    /// the misplaced start of the next lap is never left after the loop end.
    fn trim_active_tail_to(&mut self, new_start: i64) -> bool {
        let last_written = self.last_written;
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        let end = active.origin.saturating_add(active.filled as i64);
        if new_start >= end {
            return false;
        }
        let from = match last_written {
            Some((last_start, _)) => new_start.max(last_start),
            None => new_start,
        };
        if from <= active.origin || from >= end {
            return false;
        }
        let keep = (from - active.origin) as usize;
        let dropped = active.filled - keep;
        if let Some(active) = self.active.as_mut() {
            active.filled = keep;
            // T1: shrink with `filled`; the trimmed tail is no longer really recorded.
            retain_before(&mut active.coverage, &mut active.coverage_len, keep);
        }
        self.captured_frames = self.captured_frames.saturating_sub(dropped as u64);
        self.expected_next = Some(from);
        self.last_position = Some(from);
        self.last_written = None;
        self.overhang_trimmed_frames = self.overhang_trimmed_frames.saturating_add(dropped as u64);
        if keep == 0 {
            self.active = None;
        }
        true
    }

    /// Trims the active segment to an **exact** project position (resync backward correction).
    /// Not `trim_active_tail_to`, which trims from the last written block start to protect loop
    /// content; here the over-counted span came from our own block counting and the host told us
    /// the real position is earlier, so it must trim exactly to `new_start`.
    fn trim_active_tail_exact(&mut self, new_start: i64) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        let end = active.origin.saturating_add(active.filled as i64);
        if new_start <= active.origin || new_start >= end {
            return false;
        }
        let keep = (new_start - active.origin) as usize;
        // T13: fade out a short stretch before the boundary, then trim. Forward correction
        // (`bridge_silence`) already pairs a fade-out with the next block's fade-in; backward
        // correction used to only `truncate`, baking a full-scale-to-zero step into the snapshot.
        // The fade lives here so "trimming always comes with fading" is an invariant.
        let fade = DECLICK_FRAMES.min(keep);
        if fade > 0 {
            let from = keep - fade;
            for plane in active.planes.iter_mut() {
                for (index, sample) in plane[from..keep].iter_mut().enumerate() {
                    *sample *= 1.0 - (index + 1) as f32 / fade as f32;
                }
            }
        }
        let dropped = active.filled - keep;
        active.filled = keep;
        // T1: trimmed frames are no longer "recorded"; coverage and `filled` must shrink
        // together.
        retain_before(&mut active.coverage, &mut active.coverage_len, keep);
        self.captured_frames = self.captured_frames.saturating_sub(dropped as u64);
        self.expected_next = Some(new_start);
        self.last_position = Some(new_start);
        self.last_written = None;
        self.overhang_trimmed_frames = self.overhang_trimmed_frames.saturating_add(dropped as u64);
        true
    }

    /// Shifts the **whole take** (sealed + active + lookbehind pending) to a new local domain.
    /// The only correct action on an Event-FX domain switch: the audio is continuous, only the
    /// ruler changes. Missing any of these would read as Gap/Backward at the next continuity test:
    /// segment origins; the pending de-dup key (the old key equals the old start, so the next
    /// block would be dropped as a repeat); candidate readings (election/handover use `last_end`);
    /// `last_written` / `window_anchor` / `current_loop_start` / `expected_next`.
    fn rebase_take(&mut self, shift: i64) -> bool {
        if shift == 0 {
            return true;
        }
        if self.sample_rate == 0 {
            // Pending-only domain switch: while the first block is still in lookbehind, active and
            // sealed are empty but pending carries the sample rate; without it the rebase would
            // read as "not started".
            self.sample_rate = self
                .active
                .as_ref()
                .map(|segment| segment.sample_rate)
                .or_else(|| {
                    self.pendings
                        .iter()
                        .filter_map(|pending| pending.buffer.as_ref())
                        .map(|segment| segment.sample_rate)
                        .find(|rate| *rate != 0)
                })
                .unwrap_or(0);
            if self.sample_rate == 0 {
                return false;
            }
        }
        let mut dropped_total = 0_u64;
        let mut moved_any = false;
        for segment in self.sealed.iter_mut() {
            let (moved, dropped) = shift_segment(segment, shift);
            moved_any |= moved;
            dropped_total = dropped_total.saturating_add(dropped);
        }
        // Empty segments must be deleted: shifting can trim a whole segment (filled = 0), which
        // the sidecar would write as a ghost frames=0 segment and projection as a zero-length
        // clip.
        self.sealed.retain(|segment| segment.filled > 0);
        if let Some(active) = self.active.as_mut() {
            let (moved, dropped) = shift_segment(active, shift);
            moved_any |= moved;
            dropped_total = dropped_total.saturating_add(dropped);
        }
        for pending in &mut self.pendings {
            if let Some(buffer) = pending.buffer.as_mut() {
                let (moved, dropped) = shift_segment(buffer, shift);
                moved_any |= moved;
                dropped_total = dropped_total.saturating_add(dropped);
                if buffer.filled == 0 {
                    pending.ready = false;
                    pending.stream = None;
                }
            }
            // Old key = (old start, length, rate); after shifting it matches no real block.
            pending.key = None;
        }
        // Candidate readings shift too: election/handover test `last_end == start`; moving only
        // segments would make the next handover read the same pass as a jump.
        for candidate in &mut self.candidates {
            if candidate.seen {
                candidate.last_start = candidate.last_start.saturating_add(shift);
                candidate.last_end = candidate.last_end.saturating_add(shift);
            }
        }
        if !moved_any {
            return false;
        }
        let active_end = if self
            .active
            .as_ref()
            .is_some_and(|active| active.filled == 0)
        {
            self.active = None;
            None
        } else {
            self.active
                .as_ref()
                .map(|active| active.origin.saturating_add(active.filled as i64))
        };
        if let Some(end) = active_end {
            self.expected_next = Some(end);
            self.last_position = Some(end);
        } else if let Some(end) = self
            .sealed
            .iter()
            .map(|segment| segment.origin.saturating_add(segment.filled as i64))
            .max()
        {
            // Must continue from the sealed segment's end, or the next `write_block` would use 0
            // as the segment origin and write the confirm block at the take head (preview confirm
            // hits this).
            self.expected_next = Some(end);
            self.last_position = Some(end);
        } else if let Some(position) = self.last_position {
            self.last_position = Some(position.saturating_add(shift));
            self.expected_next = None;
        }
        if let Some((start, frames)) = self.last_written {
            self.last_written = Some((start.saturating_add(shift), frames));
        }
        if let Some(anchor) = self.window_anchor {
            self.window_anchor = Some(anchor.saturating_add(shift));
        }
        if let Some(loop_start) = self.current_loop_start {
            self.current_loop_start = Some(loop_start.saturating_add(shift));
        }
        if let Some(loop_end) = self.current_loop_end {
            self.current_loop_end = Some(loop_end.saturating_add(shift));
        }
        self.captured_frames = self.captured_frames.saturating_sub(dropped_total);
        self.rebases = self.rebases.saturating_add(1);
        self.rebased_frames = self.rebased_frames.saturating_add(shift.unsigned_abs());
        self.phase = CapturePhase::Recording;
        true
    }

    /// Drops the prefix before `limit` that is discontinuous with the body after a domain
    /// switch. Must go with the rebase: `rebase_take` only shifts, and VEGAS Event FX's
    /// absolute-domain pre-roll lands at `0..32768` while the first relative block sits at
    /// `36016` (3248 empty frames), leaving 0.68 s of false content plus a hole at the take
    /// head. Rules: `end == limit` adjacent, keep; `end < limit` discontinuous prefix, drop;
    /// `origin < limit < end` trim the head to `limit`; otherwise keep.
    fn prune_before(&mut self, limit: i64) -> bool {
        if limit <= 0 {
            return false;
        }
        let mut dropped = 0_u64;
        let mut segments_changed = false;
        // Returns (keep, changed, dropped frames); captures no mutable state to avoid a
        // `retain_mut` borrow conflict.
        let apply = |segment: &mut Segment| -> (bool, bool, u64) {
            if segment.filled == 0 {
                return (false, true, 0);
            }
            let end = segment.origin.saturating_add(segment.filled as i64);
            if end <= limit {
                if end == limit {
                    return (true, false, 0);
                }
                return (false, true, segment.filled as u64);
            }
            if segment.origin < limit {
                let drop = usize::try_from(limit - segment.origin).unwrap_or(usize::MAX);
                if drop >= segment.filled {
                    return (false, true, segment.filled as u64);
                }
                let keep = segment.filled - drop;
                for plane in segment.planes.iter_mut() {
                    let capacity = plane.len();
                    plane.copy_within(drop..segment.filled, 0);
                    plane.truncate(keep);
                    plane.resize(capacity, 0.0);
                }
                segment.filled = keep;
                segment.origin = limit;
                retain_after(&mut segment.coverage, &mut segment.coverage_len, drop);
                return (true, true, drop as u64);
            }
            (true, false, 0)
        };

        self.sealed.retain_mut(|segment| {
            let (keep, changed, drop) = apply(segment);
            dropped = dropped.saturating_add(drop);
            segments_changed |= changed;
            keep
        });
        if let Some(active) = self.active.as_mut() {
            let (keep, changed, drop) = apply(active);
            dropped = dropped.saturating_add(drop);
            segments_changed |= changed;
            if !keep {
                self.active = None;
            }
        }
        for pending in &mut self.pendings {
            if let Some(buffer) = pending.buffer.as_mut() {
                let (keep, changed, drop) = apply(buffer);
                dropped = dropped.saturating_add(drop);
                segments_changed |= changed;
                if !keep {
                    // Do not free the preallocated buffer (the next block reuses it); only clear
                    // its content.
                    buffer.origin = 0;
                    buffer.filled = 0;
                    buffer.coverage_len = 0;
                    pending.ready = false;
                    pending.stream = None;
                }
            }
            // Old key = old start; after trimming it matches no real block.
            pending.key = None;
        }
        // Candidate readings: election/handover test `last_end == start`, so they must be
        // trimmed too.
        for candidate in &mut self.candidates {
            if !candidate.seen {
                continue;
            }
            if candidate.last_end < limit {
                candidate.seen = false;
            } else if candidate.last_start < limit {
                candidate.last_start = limit;
            }
        }
        self.captured_frames = self.captured_frames.saturating_sub(dropped);
        self.last_written = None;
        self.window_anchor = None;
        self.current_loop_start = self.current_loop_start.filter(|start| *start >= limit);
        self.current_loop_end = self.current_loop_end.filter(|end| *end > limit);
        let active_end = self
            .active
            .as_ref()
            .map(|segment| segment.origin.saturating_add(segment.filled as i64));
        let kept_end = self
            .sealed
            .iter()
            .chain(self.active.iter())
            .map(|segment| segment.origin.saturating_add(segment.filled as i64))
            .max();
        self.expected_next = active_end.or(kept_end);
        self.last_position = self.expected_next;
        if segments_changed {
            // Recompute leading silence: the trimmed/dropped part was the take's first segment, so
            // its pre-roll no longer belongs to this take; the new first segment brings its own.
            self.take_pre_roll = 0;
            self.take_pre_roll_taken = true;
            self.pre_roll_frames = 0;
        }
        segments_changed || dropped > 0
    }

    /// Starts a segment at `origin` when there is **no** active yet: the origin must stand at the
    /// **window start** before bridging (see the design notes).
    fn begin_segment_at(&mut self, origin: i64, rate: u32) {
        if self.active.is_some() {
            return;
        }
        let Some(mut spare) = self.spares.pop() else {
            self.stop(ClosedReason::NoSpare);
            return;
        };
        spare.origin = origin;
        spare.sample_rate = rate;
        spare.pass_id = self.pass_id;
        spare.loss = SegmentLoss::None;
        spare.loop_start = self.current_loop_start;
        spare.loop_end = self.current_loop_end;
        spare.filled = 0;
        spare.peak = [0.0; 2];
        spare.closed = ClosedReason::Full;
        self.active = Some(spare);
        self.expected_next = Some(origin);
        self.last_position = Some(origin);
        self.started = true;
        // The segment now exists; the window anchor / parked span are done. Keeping them would let
        // a later `expected_next == None` (stream handover) bridge silence from a long-gone anchor.
        self.window_anchor = None;
        self.window_pending_frames = 0;
        self.window_rolled = false;
        // This segment starts at the window anchor and already bridged the pre-start silence; do
        // not add leading silence again.
        self.take_pre_roll = 0;
        self.take_pre_roll_taken = true;
    }

    /// Bridges `frames` frames with silence (resync forward correction). Returns whether all were
    /// written; when spares run short it returns false and the caller falls back to starting a
    /// new segment. **Bookkeeping only, no samples**: the span of the start window we did not
    /// record (T2). It no longer writes zeros, since that turned "we did not get samples" into
    /// "recorded silence" covering host audio at full weight. Geometry still advances (`filled` /
    /// `expected_next`), but these frames are **not in coverage**, so output falls back to host
    /// audio. Bridged frames count in `captured_frames` and `resync_bridged_frames`.
    fn advance_without_samples(&mut self, frames: usize) -> bool {
        let mut remaining = frames;
        while remaining > 0 {
            if self
                .active
                .as_ref()
                .is_some_and(|active| active.filled >= self.capacity)
            {
                if let Some(active) = self.active.take() {
                    self.sealed.push(seal(active, ClosedReason::Full));
                }
            }
            if self.active.is_none() {
                let Some(mut spare) = self.spares.pop() else {
                    return false;
                };
                spare.origin = self.expected_next.unwrap_or(0);
                spare.sample_rate = self.sample_rate;
                spare.pass_id = self.pass_id;
                spare.loss = SegmentLoss::None;
                spare.loop_start = self.current_loop_start;
                spare.loop_end = self.current_loop_end;
                spare.filled = 0;
                spare.peak = [0.0; 2];
                spare.closed = ClosedReason::Full;
                self.active = Some(spare);
            }
            let Some(active) = self.active.as_mut() else {
                return false;
            };
            let writable = remaining.min(self.capacity.saturating_sub(active.filled));
            if writable == 0 {
                return false;
            }
            let start = active.origin.saturating_add(active.filled as i64);
            // Still zero this piece: stale samples are never read once excluded from coverage, but
            // a wrongly registered range would make random pops; zeroing makes "not covered" and
            // "not written" both silent.
            for plane in active.planes.iter_mut() {
                plane[active.filled..active.filled + writable].fill(0.0);
            }
            active.filled += writable;
            let next = active.origin.saturating_add(active.filled as i64);
            self.expected_next = Some(next);
            self.last_position = Some(next);
            self.last_written = Some((start, writable));
            self.captured_frames = self.captured_frames.saturating_add(writable as u64);
            self.resync_bridged_frames = self.resync_bridged_frames.saturating_add(writable as u64);
            remaining -= writable;
        }
        true
    }
    /// Linear fade-out of the last `frames` frames of active (de-click before bridging).
    fn fade_active_tail_out(&mut self, frames: usize) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let end = active.filled;
        let fade = frames.min(end);
        if fade == 0 {
            return;
        }
        let start = end - fade;
        for plane in active.planes.iter_mut() {
            for (index, sample) in plane[start..end].iter_mut().enumerate() {
                let gain = 1.0 - (index + 1) as f32 / fade as f32;
                *sample *= gain;
            }
        }
    }

    /// Actually writes one block (clamped `start`/`frames`, source offset `skip`). `rising` = the
    /// block is a `kPlaying`/`kRecording` rising edge (may overwrite a same-geometry block written
    /// while stopped). `part` = loop-split index; piece 1 is an **intentional** backward move and
    /// skips the repeat/trim tests.
    #[allow(clippy::too_many_arguments)]
    fn write_block(
        &mut self,
        block: &InputBlock<'_>,
        start: i64,
        frames: usize,
        skip: usize,
        rate: u32,
        rising: bool,
        part: u8,
        advancing: bool,
        resync: bool,
        resync_limit_frames: u64,
    ) -> CaptureOutcome {
        if self.sample_rate == 0 {
            self.sample_rate = rate;
            self.channels = channels_of(block);
        } else if self.sample_rate != rate {
            // Project rate changed: "seconds" of recorded samples and of later blocks are no
            // longer comparable.
            self.stop(ClosedReason::RateChanged);
            return CaptureOutcome::RateChanged;
        }

        // Trim half-overlap first: at a stream handover two streams often give overlapping blocks
        // (prefetch already laid down to `P+N`, realtime starts at `P+N-M`); treating the whole
        // block as `Backward` would write the same content twice, so trim the already-recorded
        // prefix and write only the new part. A block fully inside the recorded range is either a
        // redelivery (skip) or a real loop rewind / seek (new segment, later wins). Piece 1 of a
        // loop split is an intentional move: skip this test and open a new segment as Backward.
        let raw = (start, frames);
        let mut start = start;
        let mut frames = frames;
        let mut skip = skip;
        if part == 1 {
            self.cycle_splits = self.cycle_splits.saturating_add(1);
        }
        // Resync correction is not a seek: the position we advanced in the start window may
        // differ slightly from the host's recovered one. Forward is bridged, backward trims the
        // over-counted tail; both continue the same segment.
        let mut resync_continued = false;
        if part == 0 {
            match self.expected_next {
                Some(expected) => {
                    let delta = start.saturating_sub(expected);
                    let limit = resync_limit_frames.max(64);
                    // The only criterion: the difference lies within what the counter may have
                    // missed. `resync_limit_frames` comes from `StreamGeometry` as a fact (frames
                    // the counter advanced in this pass + this block); 0 means the position always
                    // came from the host, so any difference is a real seek (no correction).
                    let magnitude = delta.unsigned_abs();
                    let bridge_limit = u64::from(rate).saturating_mul(MAX_BRIDGE_SEC);
                    let bridgeable = magnitude <= limit && magnitude <= bridge_limit;
                    let correction = resync || (self.block_counted && bridgeable);
                    if correction
                        && magnitude > 0
                        && magnitude <= limit
                        && (delta < 0 || magnitude <= bridge_limit)
                    {
                        // Bookkeeping correction: the difference is within what the counter may
                        // have missed; forward is bridged, backward trims, both continue the
                        // segment.
                        if delta > 0 {
                            self.fade_active_tail_out(DECLICK_FRAMES);
                            resync_continued = self.advance_without_samples(delta as usize);
                        } else {
                            resync_continued = self.trim_active_tail_exact(start);
                        }
                    }
                }
                None => {
                    // The start window wrote nothing: blocks parked by `stash_pending` were
                    // discarded for continuity and `expected_next` stayed `None`; the content of
                    // the whole window would be lost and the clip would start late. Anchor on the
                    // bookkeeping position of the parked block (the window **start**) and bridge
                    // with silence up to `start`. This branch does not require `resync`: it is
                    // decided by this capture's own state (nothing written yet), and a real seek
                    // after any written block still goes to `SegmentLoss::First` below.
                    if self.last_written.is_none() && self.active.is_none() && self.window_rolled {
                        if let Some(anchor) = self.window_anchor {
                            let gap = start.saturating_sub(anchor);
                            // Limit = `window_pending_frames` + this block: with `resync` false
                            // `resync_limit_frames` is 0 and `.max(64)` alone would exclude a
                            // 0.66 s window; the bridgeable span is the frames we saw but did not
                            // write (a fact, not a constant).
                            let observed = self.window_pending_frames.saturating_add(frames as u64);
                            let limit = resync_limit_frames.max(observed).max(64);
                            if gap > 0
                                && gap as u64 <= limit
                                && (gap as u64) <= u64::from(rate).saturating_mul(MAX_BRIDGE_SEC)
                            {
                                // Stand the window start up as the active origin, bridge, then
                                // write this block into the same segment: one segment throughout.
                                self.begin_segment_at(anchor, rate);
                                self.resync_bridged_frames =
                                    self.resync_bridged_frames.saturating_add(gap as u64);
                                resync_continued = self.advance_without_samples(gap as usize);
                                self.bridged_window_blocks =
                                    self.bridged_window_blocks.saturating_add(1);
                            }
                        }
                    }
                }
            }
        }
        if part == 0 {
            if let Some(expected) = self.expected_next {
                if start < expected {
                    let covered = usize::try_from(expected - start).unwrap_or(usize::MAX);
                    if covered < frames {
                        // Rising edge: overwrite the written prefix first (if still in active),
                        // then write the new tail.
                        if rising {
                            let _ = self.overwrite_range(start, covered, block, skip);
                        }
                        skip = skip.saturating_add(covered);
                        frames -= covered;
                        start = expected;
                        self.overlapped_frames =
                            self.overlapped_frames.saturating_add(covered as u64);
                    } else if self.last_written == Some(raw) {
                        if rising && self.overwrite_range(start, frames, block, skip) {
                            self.overwritten_blocks = self.overwritten_blocks.saturating_add(1);
                            self.overwritten_frames =
                                self.overwritten_frames.saturating_add(frames as u64);
                            return CaptureOutcome::Captured;
                        }
                        self.repeated_blocks = self.repeated_blocks.saturating_add(1);
                        return CaptureOutcome::Repeated;
                    } else if rising {
                        if self.overwrite_range(start, frames, block, skip) {
                            self.overwritten_blocks = self.overwritten_blocks.saturating_add(1);
                            self.overwritten_frames =
                                self.overwritten_frames.saturating_add(frames as u64);
                            return CaptureOutcome::Captured;
                        }
                        self.repeated_blocks = self.repeated_blocks.saturating_add(1);
                        return CaptureOutcome::Repeated;
                    } else if !advancing
                        && self
                            .active
                            .as_ref()
                            .is_some_and(|active| start > active.origin)
                    {
                        // A complete repeat inside active (not at its head) is not new material;
                        // a backward jump at the head may be a loop rewind / seek and must reach
                        // the Backward branch.
                        self.repeated_blocks = self.repeated_blocks.saturating_add(1);
                        return CaptureOutcome::Repeated;
                    }
                }
            }
        }
        if frames == 0 {
            self.repeated_blocks = self.repeated_blocks.saturating_add(1);
            return CaptureOutcome::Repeated;
        }

        // Loop-rewind fallback: without cycle metadata trim the tail of the previous segment that
        // crosses the new start, from the **last written block start** only.
        let trimmed = if part == 0 && !resync_continued {
            self.trim_active_tail_to(start)
        } else {
            false
        };

        // Continuity: does the previous block's end meet this block's start?
        let loss = if resync_continued {
            // Bridging / exact trimming already aligned `expected_next` with `start`; this is a
            // continuation of the same segment.
            SegmentLoss::None
        } else if trimmed {
            self.backwards = self.backwards.saturating_add(1);
            SegmentLoss::Backward
        } else {
            match self.expected_next {
                None => SegmentLoss::First,
                Some(expected) if expected == start => SegmentLoss::None,
                Some(expected) if start > expected => {
                    self.gaps = self.gaps.saturating_add(1);
                    SegmentLoss::Gap {
                        skipped_frames: (start - expected) as u64,
                    }
                }
                Some(_) => {
                    // Position went backwards: host seek back or **loop rewind**. Start a new
                    // segment, not drop: loop recording is a main use, each lap is new content,
                    // and the timeline's "later wins" rule (`timeline.rs`) keeps the last lap by
                    // default.
                    self.backwards = self.backwards.saturating_add(1);
                    SegmentLoss::Backward
                }
            }
        };
        // Conservative rewind inference without cycle metadata: rewinding to the **start of an
        // existing segment** is the only checkable evidence of "another lap of the same loop
        // region"; any other jump is not inferred (stays multiple clips). An identity already set
        // is re-checked because the inferred region may have ended and must not be inherited by
        // an unrelated recording.
        if matches!(loss, SegmentLoss::Backward) {
            if self.current_loop_start.is_none() {
                self.note_loop_identity_from_backward_jump(start);
            } else if !self.position_inside_current_loop(start) {
                self.current_loop_start = None;
                self.current_loop_end = None;
            }
        }
        // A forward jump (seek elsewhere) leaves the current loop pass: later segments must not
        // inherit `loop_start`. Small jumps do not count: a block-sized gap after a pinned start
        // window is bookkeeping rounding, and clearing the identity would split one lap in two.
        let small_gap = match loss {
            SegmentLoss::Gap { skipped_frames } => {
                skipped_frames <= (frames as u64).saturating_mul(4).max(64)
            }
            _ => false,
        };
        if matches!(loss, SegmentLoss::Gap { .. }) && !small_gap {
            self.current_loop_start = None;
            self.current_loop_end = None;
        }

        // Segment full or a jump means a new segment; a jump must split, or one segment would
        // hold two non-adjacent project times.
        let needs_new = match &self.active {
            None => true,
            Some(active) => {
                active.filled + frames > self.capacity || !matches!(loss, SegmentLoss::None)
            }
        };
        // Leading silence belongs only to the take's first segment (the capture start may be
        // later than the playback start); later segments never look back. See `take_pre_roll`.
        let first_segment = self.active.is_none()
            && self.last_written.is_none()
            && self.captured_frames == 0
            && matches!(loss, SegmentLoss::First);
        if needs_new {
            if let Some(active) = self.active.take() {
                let reason = if matches!(loss, SegmentLoss::None) {
                    ClosedReason::Full
                } else {
                    ClosedReason::Jump
                };
                self.sealed.push(seal(active, reason));
            }
            let Some(mut spare) = self.spares.pop() else {
                // Spares exhausted: stop rather than block or allocate (the user sees "recording
                // stopped", not a DAW stall or overwritten data).
                self.stop(ClosedReason::NoSpare);
                return CaptureOutcome::OutOfSpares;
            };
            // T15: leading silence is only recorded, never prepended (see `commit_pending`);
            // only `pre_roll_frames` is kept as a diagnostic and geometry is untouched.
            if first_segment && !self.take_pre_roll_taken {
                self.pre_roll_frames = self.pre_roll_frames.saturating_add(self.take_pre_roll);
            }
            // Once the first segment exists, leading-silence consumption ends: later segments
            // never look back (capacity split, loop rewind, seek).
            self.take_pre_roll = 0;
            self.take_pre_roll_taken = true;
            spare.origin = start;
            spare.sample_rate = rate;
            spare.pass_id = self.pass_id;
            spare.loss = loss;
            spare.loop_start = self.current_loop_start;
            spare.loop_end = self.current_loop_end;
            spare.filled = 0;
            spare.peak = [0.0; 2];
            spare.closed = ClosedReason::Full;
            self.active = Some(spare);
        }

        let Some(active) = self.active.as_mut() else {
            // Just created above; reaching here means `capacity == 0` (not started properly).
            self.stop(ClosedReason::NoSpare);
            return CaptureOutcome::OutOfSpares;
        };

        // An oversized block is only truncated and counted (capacity is 8 s, host blocks are
        // usually <= 6 s); truncating loses only the excess while dropping would leave a hole.
        let writable = frames.min(self.capacity.saturating_sub(active.filled));
        if writable < frames {
            self.oversized_blocks = self.oversized_blocks.saturating_add(1);
        }
        if writable == 0 {
            return CaptureOutcome::Captured;
        }
        let silent = !block.has_audio();
        if silent {
            self.silent_blocks = self.silent_blocks.saturating_add(1);
        }
        let written_offset = active.filled;
        // T1: only frames really copied from host samples count as recorded. The criterion is
        // "plane available and samples copied", not "frame count positive": a host-flagged
        // silent or too-short plane has no samples, and start-window audio is handled by
        // `advance_without_samples`, which registers no coverage. Everything else falls back to
        // host audio.
        let transcribed = block
            .planes
            .iter()
            .any(|plane| plane.is_some_and(|plane| plane.len() >= skip + writable));
        for (channel, plane) in active.planes.iter_mut().enumerate() {
            let target = &mut plane[active.filled..active.filled + writable];
            match block.planes.get(channel).copied().flatten() {
                Some(source) if source.len() >= skip + writable => {
                    target.copy_from_slice(&source[skip..skip + writable]);
                }
                // Channel missing / host-flagged silent / plane shorter than declared: write
                // zeros (skipping would leave stale buffer content, heard as random pops).
                _ => target.fill(0.0),
            }
            let peak = target.iter().fold(0.0_f32, |acc, value| {
                if value.is_finite() {
                    acc.max(value.abs())
                } else {
                    acc
                }
            });
            active.peak[channel] = active.peak[channel].max(peak);
        }
        active.filled += writable;
        if self.block_counted {
            self.counted_blocks = self.counted_blocks.saturating_add(1);
            self.counted_frames = self.counted_frames.saturating_add(writable as u64);
        }
        if transcribed {
            // Convert the sentinel first, then merge this block (see `claim_whole_before`).
            claim_whole_before(
                &mut active.coverage,
                &mut active.coverage_len,
                written_offset,
            );
            if !cover_range(
                &mut active.coverage,
                &mut active.coverage_len,
                written_offset..written_offset + writable,
            ) {
                // Slots exhausted: degrade to "whole segment captured". No allocation (audio
                // thread).
                active.coverage_overrun = true;
            }
        }
        self.expected_next = Some(start + writable as i64);
        self.last_written = Some(raw);
        self.captured_frames = self.captured_frames.saturating_add(writable as u64);
        self.last_position = self.expected_next;
        self.peak[0] = self.peak[0].max(active.peak[0]);
        self.peak[1] = self.peak[1].max(active.peak[1]);
        if resync_continued {
            // Fade in the head of the first block after bridging/trimming, paired with the
            // fade-out before bridging. Not after a rebase: a rebase keeps continuous audio and a
            // second fade-in would be a gratuitous dip.
            let fade = DECLICK_FRAMES.min(writable);
            if fade > 0 {
                for plane in active.planes.iter_mut() {
                    for (index, sample) in plane[written_offset..written_offset + fade]
                        .iter_mut()
                        .enumerate()
                    {
                        *sample *= (index + 1) as f32 / fade as f32;
                    }
                }
            }
        }

        // Exactly full: seal at once so the non-audio thread gets the complete segment early.
        if active.filled >= self.capacity {
            if let Some(active) = self.active.take() {
                self.sealed.push(seal(active, ClosedReason::Full));
            }
        }
        // The limit is tested on the audio thread: only here is the captured frame count known,
        // and the test is one integer comparison; a non-audio check would lag a block, and the
        // whole point is **not to exceed** it.
        if self.max_frames > 0 && self.captured_frames >= self.max_frames {
            self.stop(ClosedReason::LimitReached);
            return CaptureOutcome::LimitReached;
        }
        if silent {
            CaptureOutcome::SilentInput
        } else {
            CaptureOutcome::Captured
        }
    }

    /// Host stopped processing: freezes position, keeps the active segment and take, waits for
    /// the next start.
    pub fn pause(&mut self) {
        if self.started {
            self.phase = CapturePhase::Paused;
        }
        self.expected_next = None;
        self.last_written = None;
        self.window_anchor = None;
        self.window_pending_frames = 0;
        self.window_rolled = false;
    }

    /// Stops capture (idempotent).
    fn stop(&mut self, reason: ClosedReason) {
        if let Some(active) = self.active.take() {
            self.sealed.push(seal(active, reason));
        }
        self.take_pre_roll = 0;
        self.take_pre_roll_taken = true;
        if self.stopped.is_none() {
            self.stopped = Some(reason);
        }
    }
}

/// **Block geometry** the recorder's write decision needs. These four values (start / frames /
/// skip / rate) always travel together; four positional parameters would invite wrong-order
/// calls that compile and record misaligned content.
#[derive(Debug, Clone, Copy)]
pub struct BlockGeometry {
    /// Effective start of this block in the project domain (negative position clamped).
    pub start: i64,
    /// Effective frame count (`skip` already subtracted).
    pub frames: usize,
    /// Frames clamped from the block head (host pre-roll).
    pub skip: usize,
    pub rate: u32,
}

/// The subset of **block-level evidence** the recorder's write decision needs. An explicit subset
/// (not `render::extension::BlockEvidence`, which serves output arbitration with a dozen more
/// fields) so the two concerns need not evolve in lockstep; picked from `BlockContext` /
/// `BlockEvidence` at the two construction points in `on_block_with_context`.
#[derive(Debug, Clone, Copy)]
pub struct BlockEvidence {
    /// Weak evidence that the position stream advances (the only start basis when the host does
    /// not report `kPlaying`).
    pub flow: bool,
    /// Rising edge of `kPlaying` / `kRecording`.
    pub rising: bool,
    /// Index of the split piece this block belongs to (0 = no split).
    pub part: u8,
    pub advancing: bool,
    /// The position was realigned (backward seek).
    pub resync: bool,
    pub resync_limit_frames: u64,
    /// Frames of continuous silence before this block (leading silence included).
    pub preceding_silent_frames: u64,
    pub counted: bool,
    pub transport_active: bool,
    pub start_window: bool,
    pub epoch: u64,
    pub new_epoch: bool,
    pub rebase_frames: i64,
    /// Discontinuous prefix before this local position to discard after a domain switch (0 =
    /// no trimming).
    pub prune_before: i64,
}
/// Seals: truncates the planes to the written length so "plane length == segment length" holds
/// on delivery. `truncate` is safe on the audio thread: for `f32` it only changes the length
/// field (no free, no allocation, no data move).
fn seal(mut segment: Segment, reason: ClosedReason) -> Segment {
    let filled = segment.filled;
    for plane in &mut segment.planes {
        plane.truncate(filled);
    }
    segment.closed = reason;
    segment
}

/// The sample rate must be a finite, normal value, otherwise this block has no usable time base.
/// Whether this block has any non-zero sample (supporting election evidence). One sequential
/// scan of the whole block on the audio thread, the same order as the following copy, and it is
/// what keeps a silent ASIO Guard stream from overriding prefetch content. Any non-zero channel
/// counts; NaN/Inf count as content (later discard rules handle them).
fn block_has_signal(block: &InputBlock<'_>, skip: usize, frames: usize) -> bool {
    block.planes.iter().flatten().any(|plane| {
        let end = skip.saturating_add(frames).min(plane.len());
        plane
            .get(skip..end)
            .is_some_and(|samples| samples.iter().any(|sample| *sample != 0.0))
    })
}

fn normalize_rate(rate: f64) -> Option<u32> {
    if !rate.is_finite() || rate <= 0.0 {
        return None;
    }
    let rounded = rate.round();
    if !(8000.0..=384_000.0).contains(&rounded) {
        return None;
    }
    Some(rounded as u32)
}

/// Number of channels this block really has (only the first two are used).
fn channels_of(block: &InputBlock<'_>) -> u8 {
    let count = block.planes.iter().filter(|plane| plane.is_some()).count();
    count.clamp(1, 2) as u8
}

#[cfg(test)]
mod tests;
