//! Per-process-stream block geometry, activity window and output seam state (audio thread
//! reads and writes, lock-free).
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/stream.md
use super::host_clock::{ClockDomain, ClockState, Continuity, RawDomain};
use super::timebase::TimebaseKind;
use super::*;

/// Block geometry of one process stream (audio thread writes, lock-free). Position
/// bookkeeping has a single clock; see the docs page.
/// Tail of 128 frames for the boundary probe (atomic arrays have no `Default`).
pub(super) struct BoundaryTail(pub(super) [AtomicU32; 128]);

impl Default for BoundaryTail {
    fn default() -> Self {
        Self(std::array::from_fn(|_| AtomicU32::new(0)))
    }
}

/// "Unknown position" initial value for an `i64` atomic. A wrapper is needed because
/// `AtomicI64::default()` is 0, a legal position, and would read "never written" as `Some(0)`.
pub(super) struct NoPosition(AtomicI64);

impl Default for NoPosition {
    fn default() -> Self {
        Self(AtomicI64::new(NO_POSITION))
    }
}

impl std::ops::Deref for NoPosition {
    type Target = AtomicI64;

    fn deref(&self) -> &AtomicI64 {
        &self.0
    }
}

/// "Unknown" initial value of `projectTimeMusic` (NaN).
pub(super) struct NoMusic(AtomicU64);

impl Default for NoMusic {
    fn default() -> Self {
        Self(AtomicU64::new(f64::NAN.to_bits()))
    }
}

impl std::ops::Deref for NoMusic {
    type Target = AtomicU64;

    fn deref(&self) -> &AtomicU64 {
        &self.0
    }
}

/// Which gate announced a `new_pass`. Only these five entries can re-anchor the position;
/// the capture-side "window exhausted / promotion" deliberately is not one: a pinned
/// timeline must not be re-anchored by a window boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PassReason {
    /// New playback / new offline pass.
    Epoch = 1,
    /// The host reported a new position (a real seek).
    Seek = 2,
    /// Loop wrap.
    Cycle = 4,
    /// kPlaying rose again after a host stall (no kPlaying=0 block in between).
    Edge = 8,
    /// The transport session was reset (`setProcessing(false)` / component stop).
    Reset = 16,
}

impl PassReason {
    pub(super) fn code(self) -> u32 {
        self as u32
    }

    pub(super) fn from_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::Epoch),
            2 => Some(Self::Seek),
            4 => Some(Self::Cycle),
            8 => Some(Self::Edge),
            16 => Some(Self::Reset),
            _ => None,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Epoch => "epoch",
            Self::Seek => "seek",
            Self::Cycle => "cycle",
            Self::Edge => "edge",
            Self::Reset => "reset",
        }
    }
}

/// Why a feed stream **has no project anchor yet**. "Unknown" is classified because "no project
/// position for this block" means either "we have not computed it" (a defect, warn) or "by design"
/// (digital silence, too few frames, or the content index has no unique candidate yet, where
/// passthrough is the only correct output); see the docs page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum AnchorAbsence {
    /// Has an anchor (normal).
    #[default]
    None = 0,
    /// Mapping table empty or being written: **we do not know** where this block belongs.
    Mapping = 1,
    /// This block is silent; the probe by design does not spend its chance on it.
    Silent = 2,
    /// This block is too short to fold enough envelope cells; same as above.
    Short = 3,
    /// Content names a position but the mapping table lacks that piece (generation mismatch).
    Unmapped = 7,
    /// Mapping mode is raw and the host has not given a raw start yet.
    NoRaw = 8,
    /// The fed frame is past the end this piece can cover (prefetch after the clip end).
    PastEnd = 9,
    /// Waiting for evidence: the content index has no unique candidate yet, or is not available. By
    /// design, unlike `Mapping`: every block before the clip ends up here. The `tape alignment:`
    /// line has the details.
    Unconfirmed = 10,
}

impl AnchorAbsence {
    pub(super) fn code(self) -> u8 {
        self as u8
    }

    pub(super) fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Mapping,
            2 => Self::Silent,
            3 => Self::Short,
            7 => Self::Unmapped,
            8 => Self::NoRaw,
            9 => Self::PastEnd,
            10 => Self::Unconfirmed,
            _ => Self::None,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Mapping => "mapping",
            Self::Silent => "silent",
            Self::Short => "short",
            Self::Unmapped => "unmapped",
            Self::NoRaw => "no-raw",
            Self::PastEnd => "past-end",
            Self::Unconfirmed => "unconfirmed",
        }
    }
    /// Whether this reason is **by design** (passthrough is the correct answer, not a fault):
    /// silence, too short, and waiting for a unique content match. Every other reason means we
    /// should have known the position.
    pub(super) fn is_expected(self) -> bool {
        matches!(self, Self::Silent | Self::Short | Self::Unconfirmed)
    }
}
#[derive(Default)]
pub(super) struct StreamGeometry {
    pub(super) seen: AtomicBool,
    pub(super) last_start: AtomicI64,
    pub(super) last_frames: AtomicU32,
    pub(super) last_end: AtomicI64,
    /// Consecutive blocks with the same start.
    pub(super) same_start: AtomicU32,
    /// Whether one "significantly larger" extension block was already allowed at this start.
    pub(super) extension_used: AtomicBool,

    // -- PassClock --
    /// Anchor of this pass: the position the host reported **last**.
    pub(super) anchor: AtomicI64,
    /// Frames delivered since `anchor` (excluding the current block).
    pub(super) frames_since_anchor: AtomicU64,
    /// Consecutive frames whose position came from the **counter**. A fact, not a budget:
    /// monotonic and unbounded (see the docs page).
    pub(super) counted_run: AtomicU64,
    /// Position-domain offset (frames): `position = raw_start + domain_offset`; cleared on
    /// `new_pass` (see the docs page).
    pub(super) domain_offset: AtomicI64,
    /// UI playhead correction (frames); affects UI publication only, never tape bookkeeping
    /// (see the docs page).
    pub(super) playhead_offset: AtomicI64,
    /// Measured lead (frames) of the host render cache over its UI playhead; meaningless
    /// while `render_lead_valid` is false. Kept across passes.
    pub(super) render_lead: AtomicI64,
    pub(super) render_lead_valid: AtomicBool,
    /// Last observed warm-up window width (frames); 0 = no evidence; upper bound of
    /// `render_lead`.
    pub(super) pre_roll_window: AtomicI64,
    /// `kPlaying` of the previous block.
    pub(super) last_playing: AtomicBool,
    /// Transport session phase (see `hifishifter_capture::transport::SessionPhase`).
    pub(super) session_phase: AtomicU8,
    /// Transport session sequence; increments on every new playback / offline pass.
    pub(super) session_epoch: AtomicU64,
    /// Frames received this session (2 s domain-switch window, 1 s start window).
    pub(super) session_frames: AtomicU64,
    /// Current host timebase (see `timebase::TimebaseKind`).
    pub(super) timebase_kind: AtomicU8,
    /// Local domain offset: local = raw + offset.
    pub(super) timebase_offset: AtomicI64,
    /// Frames of the last whole-take shift (diagnostic; positive = right).
    pub(super) last_rebase: AtomicI64,
    /// Number of whole-take shifts.
    pub(super) rebase_count: AtomicU64,
    /// Pass sequence of this stream (R1 increments). `0` = no block yet.
    pub(super) pass: AtomicU64,
    /// [`PassReason`] bit code of the last `new_pass`.
    pub(super) pass_reason: AtomicU32,
    /// Position rewinds that carry `new_pass` (see the docs page).
    pub(super) pass_rewinds: AtomicU64,
    /// Raw readings of the latest pass: the audio thread only stores, the host tick formats
    /// the log line (no log lock or allocation on the audio thread).
    pub(super) pass_raw: AtomicI64,
    pub(super) pass_local: AtomicI64,
    pub(super) pass_frames: AtomicU32,
    /// Kind of this pass (`CapturePassKind::code`).
    pub(super) pass_kind: AtomicU8,
    /// Timeline kind of this stream (`FeedKind::code`: 0 = transport, 1 = pinned).
    pub(super) feed: AtomicU8,
    /// Blocks / frames walked by this feed stream.
    pub(super) feed_blocks: AtomicU64,
    pub(super) feed_frames: AtomicU64,
    /// Whether the one-shot start window has been used.
    pub(super) window_spent: AtomicBool,
    /// Frames of "pinned + has signal" accumulated (promotion criterion, `FEED_PROMOTE_SEC`).
    pub(super) pinned_signal_frames: AtomicU64,
    /// Frames fed since the start of this feed stream (feed domain, see the docs page).
    pub(super) feed_frames_total: AtomicU64,
    /// Project anchor of this feed stream (atomic form of `project_map::FeedAnchor`);
    /// cleared by `reset_transport_session`.
    pub(super) anchor_project_zero: AtomicI64,
    /// Frames this feed stream can still go; 0 = no anchor.
    pub(super) anchor_feed_end: AtomicI64,
    pub(super) anchor_take: AtomicU64,
    /// `AnchorSource` code: 0 = no anchor, 1 = playhead, 2 = clip start, 3 = content.
    pub(super) anchor_source: AtomicU8,
    /// Mapping-table generation when anchoring.
    pub(super) anchor_revision: AtomicU64,
    /// Why the latest anchor solve found none (`AnchorAbsence` code; 0 = has one).
    pub(super) anchor_absent: AtomicU8,
    /// Host raw of this stream's first block when anchoring.
    pub(super) anchor_first_raw: AtomicI64,

    // Tape index alignment: the `AlignmentTracker` as atomics.
    pub(super) alignment_candidate_count: AtomicU8,
    pub(super) alignment_candidate_overflow: AtomicBool,
    pub(super) alignment_candidate_revision: AtomicU64,
    pub(super) alignment_candidate_first_raw: AtomicI64,
    pub(super) alignment_candidate_zero:
        [AtomicI64; hifishifter_capture::alignment_tracker::MAX_ALIGNMENT_CANDIDATES],
    pub(super) alignment_candidate_take:
        [AtomicU64; hifishifter_capture::alignment_tracker::MAX_ALIGNMENT_CANDIDATES],
    pub(super) alignment_candidate_support_blocks:
        [AtomicU32; hifishifter_capture::alignment_tracker::MAX_ALIGNMENT_CANDIDATES],
    pub(super) alignment_candidate_support_frames:
        [AtomicU32; hifishifter_capture::alignment_tracker::MAX_ALIGNMENT_CANDIDATES],
    pub(super) alignment_candidate_first_before:
        [AtomicI64; hifishifter_capture::alignment_tracker::MAX_ALIGNMENT_CANDIDATES],
    pub(super) alignment_candidate_last_end:
        [AtomicI64; hifishifter_capture::alignment_tracker::MAX_ALIGNMENT_CANDIDATES],
    /// The tape index was available on this block.
    pub(super) alignment_index_ready: AtomicBool,
    /// Blocks looked up in the index.
    pub(super) alignment_lookup_blocks: AtomicU64,
    /// Occurrences hit by all windows (how repetitive the material is).
    pub(super) alignment_window_hits: AtomicU64,
    /// Blocks with at least one candidate (or an overflow).
    pub(super) alignment_candidate_blocks: AtomicU64,
    /// Ambiguous blocks (several candidates, or an overflow).
    pub(super) alignment_ambiguous_blocks: AtomicU64,
    /// Most candidates seen on one block (one above the cap on an overflow).
    pub(super) alignment_max_candidates: AtomicU64,
    /// Frames of the blocks with candidates.
    pub(super) alignment_evidence_frames: AtomicU64,
    /// Zero point locked last by the content index.
    pub(super) alignment_locked_zero: NoPosition,
    /// Feed frames from the first evidence to the lock.
    pub(super) alignment_lock_latency_frames: AtomicI64,
    /// Blocks that contradicted a candidate or the locked anchor.
    pub(super) alignment_contradictions: AtomicU64,

    /// How often `hint` would have been taken as the playhead under the old rule, which `Auto`
    /// refuses in the pinned domain. Without it, "why no anchor" would only read `anchor=none`.
    pub(super) anchor_position_suppressed: AtomicU64,
    /// Host raw of the first block (diagnostics; `NO_POSITION` = unknown).
    pub(super) feed_first_raw: NoPosition,
    /// Whether this feed stream completed the 0.5 s promotion.
    pub(super) feed_promoted: AtomicBool,
    /// Absolute `continuousTimeSamples` / `projectTimeMusic` at anchor time (see the docs page).
    pub(super) continuous_anchor: AtomicI64,
    pub(super) music_anchor: AtomicU64,

    pub(super) last_raw_start: AtomicI64,
    pub(super) last_continuous: AtomicI64,
    pub(super) last_music_bits: AtomicU64,
    pub(super) last_position: AtomicI64,
    pub(super) last_source: AtomicU8,

    // -- Readings (I-3: does the position continue block by block) --
    /// Blocks whose position went backwards; 0 in steady state.
    pub(super) clock_rewinds: AtomicU64,
    /// Min / max absolute position delta (frames); both equal the block length in steady state.
    pub(super) clock_delta_min: AtomicU64,
    pub(super) clock_delta_max: AtomicU64,
    pub(super) clock_deltas: AtomicU64,
    /// Times R3 saw "host-reported position differs from the counter".
    pub(super) jumps: AtomicU64,
    /// Signed magnitude (frames) of the last jump; positive = counter behind the host.
    pub(super) last_jump: AtomicI64,
    /// Blocks / frames advanced by the **counter**; orthogonal to `position_source`.
    pub(super) counted_blocks: AtomicU64,
    pub(super) counted_frames: AtomicU64,

    pub(super) blocks: AtomicU64,
    pub(super) rolling_blocks: AtomicU64,
    pub(super) resting_blocks: AtomicU64,
    pub(super) rising_edges: AtomicU64,
    pub(super) continuous_used: AtomicU64,
    pub(super) music_used: AtomicU64,
    pub(super) position_resyncs: AtomicU64,
    pub(super) cycle_wraps: AtomicU64,
    pub(super) cycle_wrap_unknown: AtomicU64,

    /// Bitmap of the last 8 blocks whose content differed from the previous block ("content
    /// changing" is the evidence of flowing audio, not "has signal"; see the docs page).
    pub(super) activity_changed: AtomicU32,
    /// Blocks observed so far (saturating).
    pub(super) activity_seen: AtomicU32,
    /// Content fingerprint of the previous block.
    pub(super) activity_hash: AtomicU64,
    pub(super) activity_hash_valid: AtomicBool,
    /// Consecutive blocks with unchanged content (cleared on any change).
    pub(super) unchanged_run: AtomicU32,
    /// Whether the stream was in an "unchanged" run **before** this block was processed.
    pub(super) was_stationary: AtomicBool,
    /// Consecutive silent frames immediately before this block while the position was pinned
    /// (capture synthesizes equal-length silence; see the docs page).
    pub(super) trailing_silent_frames: AtomicU64,
    /// Whether this block is all zeros (diagnostic and repeated-delivery criterion only).
    pub(super) last_block_silent: AtomicBool,

    // -- HostClock (single local timeline) --
    /// Current coordinate domain (`ClockDomain::code`).
    pub(super) clock_domain: AtomicU8,
    /// Absolute start of the event in the project (`NO_POSITION` = unknown).
    pub(super) clock_event_origin: NoPosition,
    /// Raw position of the first authorized block of this take (`NO_POSITION` = unknown).
    pub(super) clock_capture_origin: NoPosition,
    pub(super) clock_session_first_raw: NoPosition,
    /// First-block raw of `PendingAbsolute` and the `projectTimeMusic` bits of that block.
    pub(super) clock_pending_raw: AtomicI64,
    pub(super) clock_pending_music_bits: NoMusic,
    /// `projectTimeMusic` of the previous block (to detect "the reading changed scale").
    pub(super) clock_last_music_bits: NoMusic,
    pub(super) clock_event_max_local: AtomicI64,
    pub(super) clock_last_raw: AtomicI64,
    pub(super) clock_last_local_end: AtomicI64,
    pub(super) clock_last_frames: AtomicU32,
    pub(super) clock_session_frames: AtomicU64,
    pub(super) clock_continuity: AtomicU8,
    pub(super) clock_provisional: AtomicBool,
    /// Tail of the audio boundary probe (last 128 frames, f32 bit pattern).
    pub(super) boundary_tail: BoundaryTail,
    pub(super) boundary_tail_len: AtomicU32,
    pub(super) boundary_last: AtomicU8,
}

/// Observation window (blocks) of "audio is flowing": 8 blocks is about 170 ms of tail after
/// a stop at 1024/48k (see the docs page).
pub(super) const ACTIVITY_WINDOW_BLOCKS: u32 = 8;
/// Minimum number of blocks with changed content in the window for audio to count as flowing.
/// 1, not 2: requiring 2 would lose the first block of playback (see the docs page).
pub(super) const ACTIVITY_MIN_CHANGES: u32 = 1;
/// Upper bound (seconds) of **leading silence** accumulated in one pass. It limits only the
/// `trailing_silent_frames` accumulation and the `start_window` width, never position advance
/// (see the docs page).
pub(super) const PRE_ROLL_CAP_SEC: f64 = 1.0;
/// Sentinel for "unknown position". Not 0: Event at project 0, Track at 0 and playing from 0
/// inside an Event are all legal shapes.
pub(super) const NO_POSITION: i64 = i64::MIN;

fn position_option(value: i64) -> Option<i64> {
    (value != NO_POSITION).then_some(value)
}

impl StreamGeometry {
    /// Reads back the domain resolved by the previous block (with the real origin).
    pub(super) fn clock_domain(&self) -> ClockDomain {
        let origin = position_option(self.clock_event_origin.load(Ordering::Acquire));
        match self.clock_domain.load(Ordering::Acquire) {
            1 => ClockDomain::Project,
            2 => origin.map_or(ClockDomain::Unknown, |origin| ClockDomain::Event {
                origin,
                raw_domain: RawDomain::Absolute,
            }),
            3 => origin.map_or(ClockDomain::Unknown, |origin| ClockDomain::Event {
                origin,
                raw_domain: RawDomain::Relative,
            }),
            4 => ClockDomain::PendingAbsolute,
            _ => ClockDomain::Unknown,
        }
    }

    /// Rebuilds the HostClock state from the atomics (audio thread, lock-free).
    pub(super) fn load_clock_state(&self) -> ClockState {
        let origin = position_option(self.clock_event_origin.load(Ordering::Acquire));
        let domain = self.clock_domain();
        let capture_origin = position_option(self.clock_capture_origin.load(Ordering::Acquire));
        let session_first = position_option(self.clock_session_first_raw.load(Ordering::Acquire));
        let pending_music = f64::from_bits(self.clock_pending_music_bits.load(Ordering::Acquire));
        let last_music = f64::from_bits(self.clock_last_music_bits.load(Ordering::Acquire));
        ClockState {
            domain,
            event_origin: origin,
            capture_origin_raw: capture_origin,
            session_first_raw: session_first,
            pending_raw: self.clock_pending_raw.load(Ordering::Acquire),
            pending_music: pending_music.is_finite().then_some(pending_music),
            last_music: last_music.is_finite().then_some(last_music),
            event_max_local: self.clock_event_max_local.load(Ordering::Acquire),
            last_raw: self.clock_last_raw.load(Ordering::Acquire),
            last_local_end: self.clock_last_local_end.load(Ordering::Acquire),
            last_frames: self.clock_last_frames.load(Ordering::Acquire),
            session_frames: self.clock_session_frames.load(Ordering::Acquire),
            last_continuity: Continuity::from_code(self.clock_continuity.load(Ordering::Acquire)),
            provisional: self.clock_provisional.load(Ordering::Acquire),
            last_playing: self.last_playing.load(Ordering::Acquire),
            start_window_open: self.session_phase.load(Ordering::Acquire) == 1,
        }
    }

    /// Writes the HostClock state back to the atomics.
    pub(super) fn store_clock_state(&self, state: &ClockState) {
        self.clock_domain
            .store(state.domain.code(), Ordering::Release);
        self.clock_event_origin
            .store(state.event_origin.unwrap_or(NO_POSITION), Ordering::Release);
        self.clock_capture_origin.store(
            state.capture_origin_raw.unwrap_or(NO_POSITION),
            Ordering::Release,
        );
        self.clock_session_first_raw.store(
            state.session_first_raw.unwrap_or(NO_POSITION),
            Ordering::Release,
        );
        self.clock_pending_raw
            .store(state.pending_raw, Ordering::Release);
        self.clock_pending_music_bits.store(
            state.pending_music.unwrap_or(f64::NAN).to_bits(),
            Ordering::Release,
        );
        self.clock_last_music_bits.store(
            state.last_music.unwrap_or(f64::NAN).to_bits(),
            Ordering::Release,
        );
        self.clock_event_max_local
            .store(state.event_max_local, Ordering::Release);
        self.clock_last_raw.store(state.last_raw, Ordering::Release);
        self.clock_last_local_end
            .store(state.last_local_end, Ordering::Release);
        self.clock_last_frames
            .store(state.last_frames, Ordering::Release);
        self.clock_session_frames
            .store(state.session_frames, Ordering::Release);
        self.clock_continuity
            .store(state.last_continuity.code(), Ordering::Release);
        self.clock_provisional
            .store(state.provisional, Ordering::Release);
    }

    /// Session boundary: clears session-level readings only, keeps the instance-level event
    /// origin.
    pub(super) fn reset_clock_session(&self) {
        let mut state = self.load_clock_state();
        state.reset_session();
        self.store_clock_state(&state);
        self.boundary_tail_len.store(0, Ordering::Release);
        self.boundary_last
            .store(Continuity::Unknown.code(), Ordering::Release);
    }

    /// Audio boundary continuity probe: judges the first-order difference at the block
    /// boundary (a continuous signal's next frame stays near the previous slope; a seek splices
    /// two unrelated waveforms), using 128 frames of local energy and one difference; silence
    /// returns Unknown. A tail/head dot product would not work: adjacent blocks do not overlap.
    pub(super) fn note_boundary(&self, plane: Option<&[f32]>) -> Continuity {
        const WINDOW: usize = 128;
        let Some(plane) = plane.filter(|plane| plane.len() >= 2) else {
            self.boundary_tail_len.store(0, Ordering::Release);
            return Continuity::Unknown;
        };
        let head_len = plane.len().min(WINDOW);
        let head = &plane[..head_len];
        let head_energy: f64 = head.iter().map(|v| f64::from(*v) * f64::from(*v)).sum();
        let head_rms = (head_energy / head_len as f64).sqrt();
        let tail_len = self.boundary_tail_len.load(Ordering::Acquire) as usize;
        let mut continuity = Continuity::Unknown;
        if tail_len >= 2 && head_len >= 1 {
            let mut tail = [0.0_f32; WINDOW];
            for (index, slot) in self.boundary_tail.0.iter().take(tail_len).enumerate() {
                tail[index] = f32::from_bits(slot.load(Ordering::Acquire));
            }
            let tail = &tail[..tail_len];
            let tail_energy: f64 = tail.iter().map(|v| f64::from(*v) * f64::from(*v)).sum();
            let tail_rms = (tail_energy / tail_len as f64).sqrt();
            let scale = tail_rms.max(head_rms);
            if scale > 1e-6 {
                let last = tail[tail_len - 1];
                let previous = tail[tail_len - 2];
                let step = (head[0] - last).abs();
                let slope = (last - previous).abs();
                let reference = slope.max(scale as f32);
                let ratio = step / reference.max(1e-6);
                continuity = if ratio <= 0.75 {
                    Continuity::Continuous
                } else if ratio >= 2.0 {
                    Continuity::Discontinuous
                } else {
                    Continuity::Unknown
                };
            }
        }
        let start = plane.len().saturating_sub(WINDOW);
        let tail_slice = &plane[start..];
        for (index, slot) in self.boundary_tail.0.iter().enumerate() {
            let value = tail_slice.get(index).copied().unwrap_or(0.0);
            slot.store(value.to_bits(), Ordering::Release);
        }
        self.boundary_tail_len
            .store(tail_slice.len() as u32, Ordering::Release);
        self.boundary_last
            .store(continuity.code(), Ordering::Release);
        continuity
    }

    pub(super) fn boundary_continuity(&self) -> Continuity {
        Continuity::from_code(self.boundary_last.load(Ordering::Acquire))
    }

    /// Records this block's content fingerprint; answers "is this block the same content as
    /// the previous one".
    pub(super) fn note_activity(&self, hash: u64) -> bool {
        let previous_valid = self.activity_hash_valid.swap(true, Ordering::AcqRel);
        let previous = self.activity_hash.swap(hash, Ordering::AcqRel);
        let changed = previous_valid && previous != hash;
        self.was_stationary.store(
            self.unchanged_run.load(Ordering::Acquire) > 0,
            Ordering::Release,
        );
        if changed {
            self.unchanged_run.store(0, Ordering::Release);
        } else if previous_valid {
            self.unchanged_run.fetch_add(1, Ordering::Relaxed);
        }
        // Keep only the last 8 bits; `changed` takes the lowest.
        let window = self.activity_changed.load(Ordering::Acquire);
        let window = (window << 1) | u32::from(changed);
        self.activity_changed.store(
            window & ((1 << ACTIVITY_WINDOW_BLOCKS) - 1),
            Ordering::Release,
        );
        self.activity_seen
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |seen| {
                Some(seen.saturating_add(1))
            })
            .ok();
        changed
    }

    /// Records whether this block is all zeros (called by `capture_observe` before the
    /// geometry decision).
    pub(super) fn note_block_silence(&self, silent: bool) {
        self.last_block_silent.store(silent, Ordering::Release);
    }

    /// Whether enough "content changed" blocks are in the recent window.
    pub(super) fn activity_moving(&self) -> bool {
        self.activity_changed.load(Ordering::Acquire).count_ones() >= ACTIVITY_MIN_CHANGES
    }

    /// Whether audio is "flowing" in this block (the host really delivers time-adjacent
    /// samples). The **only** counter criterion; silence counts as flowing, a stall (same
    /// non-zero content repeated) does not. See the docs page.
    pub(super) fn flowing(&self) -> bool {
        let silent = self.last_block_silent.load(Ordering::Acquire);
        let stalled = self.unchanged_run.load(Ordering::Acquire) > 0 && !silent;
        (self.activity_moving() || silent) && !stalled
    }
}

/// Frames covered by one content-fingerprint scan (a fixed block-start prefix, so alternating
/// block lengths do not matter; 512 contiguous samples, not sampling). See the docs page.
pub(super) const ACTIVITY_FINGERPRINT_FRAMES: usize = 512;

/// One scan yields both the content fingerprint and "all zeros" (one pass instead of two).
pub(super) fn block_fingerprint(
    block: &hifishifter_capture::recorder::InputBlock<'_>,
) -> (u64, bool) {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut silent = true;
    for plane in block.planes.iter().flatten() {
        for (index, sample) in plane.iter().enumerate() {
            if *sample != 0.0 {
                silent = false;
            }
            if index < ACTIVITY_FINGERPRINT_FRAMES {
                hash ^= u64::from(sample.to_bits());
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    (hash, silent)
}

/// Whether this block is all zeros (tests only; production gets it from
/// [`block_fingerprint`]).
#[cfg(test)]
pub(super) fn block_is_silent(block: &hifishifter_capture::recorder::InputBlock<'_>) -> bool {
    block_fingerprint(block).1
}

/// Position/phase verdict of one stream on this block.
#[derive(Clone, Copy, Debug)]
pub(super) struct StreamBlock {
    /// **Tape position** (feed domain): drives tape writes, loop splitting and I-3 continuity;
    /// snapshot reads and the UI playhead read `project_position`.
    pub(super) position: i64,
    /// **Project position** (project domain); `NO_POSITION` = no mapping yet. Differs from
    /// `position` on a pinned feed (see the docs page).
    pub(super) project_position: i64,
    /// Host raw `projectTimeSamples`.
    pub(super) raw_start: i64,
    pub(super) phase: TransportPhase,
    pub(super) had_previous: bool,
    pub(super) cycle_wrap: bool,
    /// This block begins a new pass (loop wrap or position going backwards).
    pub(super) new_pass: bool,
    /// Whether audio was observed flowing recently on this stream.
    pub(super) activity_moving: bool,
    /// The host **corrected the position we counted** on this block (R3).
    pub(super) resync: bool,
    /// Largest frame difference accepted as a bookkeeping correction.
    pub(super) resync_limit_frames: u64,
    /// Consecutive silent frames before this block.
    pub(super) preceding_silent_frames: u64,
    /// Position advanced by the **counter** (host reported none); orthogonal to
    /// `position_source` (see the docs page).
    pub(super) counted: bool,
    /// Rising edge long after a stop: earlier accumulated silence is deducted from the lead.
    pub(super) discard_pre_roll: bool,
    /// The play/record start window is still open (gating lets silence through).
    pub(super) start_window: bool,
    /// Equals the previous block and is non-zero (FL repeated delivery on stop).
    pub(super) repeated_nonzero: bool,
    /// Which host clock the position came from (not "is it trustworthy"; see the docs page).
    pub(super) position_source: PositionSource,
    /// Transport epoch of this block.
    pub(super) epoch: u64,
    /// Whether this block may advance the position / write capture.
    pub(super) transport_active: bool,
    /// Whether the transport session starting here is a new epoch.
    pub(super) new_epoch: bool,
    /// Frames the whole take shifts on a domain switch; 0 = none.
    pub(super) rebase_frames: i64,
    /// Discontinuous prefix before this local position to discard after a domain switch
    /// (0 = no pruning).
    pub(super) prune_before: i64,
    /// The position may be published to the UI / output arbitration.
    pub(super) position_trusted: bool,
    /// Whether the project position is meaningful; explicit, not a `NO_POSITION` comparison.
    pub(super) project_position_valid: bool,
    /// Why there is no project position (when `project_position_valid` is false); carried to
    /// `BlockEvidence` (see [`AnchorAbsence`]).
    pub(super) anchor_absence: AnchorAbsence,
    /// UI playhead correction (frames): UI publication uses `position - playhead_offset`, tape
    /// bookkeeping still uses `position`.
    pub(super) playhead_offset: i64,
    /// The position is not published for now (`PendingAbsolute`).
    pub(super) publish_deferred: bool,
    /// Transport generation (advanced by `reset_transport_session`).
    pub(super) transport_generation: u64,
    /// This block comes from a frozen preview pass.
    pub(super) preview: bool,
    /// Host timebase in effect (diagnostics).
    pub(super) timebase: TimebaseKind,
}

/// Host time fields available for this block (all optional; falls back to the project
/// position when missing). `pub(crate)` because it appears in the parameters of the
/// `pub(crate)` `ExtensionOwner::note_block_trace` (avoids a `private_interfaces` warning).
#[derive(Clone, Copy, Default)]
pub(crate) struct StreamTime {
    pub(super) continuous: Option<i64>,
    pub(super) music: Option<f64>,
    pub(super) tempo: Option<f64>,
    pub(super) cycle_active: bool,
    pub(super) cycle_valid: bool,
    pub(super) cycle_start_music: f64,
    pub(super) cycle_end_music: f64,
}

impl StreamTime {
    /// Takes values from the **format-independent** block description (VST3 state bits are
    /// already decoded in `BlockContext::from_vst3`).
    pub(super) fn from_context(context: &crate::block_context::BlockContext) -> Self {
        Self {
            continuous: context.continuous,
            music: context.music,
            tempo: context.tempo,
            cycle_active: context.cycle_active,
            cycle_valid: context.cycle_valid,
            cycle_start_music: context.cycle_start_music,
            cycle_end_music: context.cycle_end_music,
        }
    }
}

/// Declick length (frames) for an output source switch: about 1.3 ms at 48 kHz, enough to
/// remove a step. This is the **default** width; two treatments of the same material use
/// [`OUTPUT_WIDE_CROSSFADE_FRAMES`].
pub(super) const OUTPUT_DECLICK_FRAMES: usize = 64;

/// History length (frames) kept by the seam state: 20 ms at 48 kHz. The buffer is sized for
/// the widest fade, `fade_len` picks the width per fade, so all widths share one state and
/// the audio thread only writes atomics and never allocates.
pub(super) const DECLICK_HISTORY_FRAMES: usize = 960;

/// Crossfade width (frames) for `Raw <-> Processed`: 20 ms at 48 kHz. They are two
/// treatments of the same material (highly correlated), so an equal-power crossfade does not
/// double the voice (see the docs page).
pub(super) const OUTPUT_WIDE_CROSSFADE_FRAMES: usize = 960;
/// Fade-in width (frames) of the **first block** of a stream: 5 ms at 48 kHz. Wider than
/// `OUTPUT_DECLICK_FRAMES` because the first block has no old side; not 20 ms because that
/// would sound muffled at the start (see the docs page).
pub(super) const OUTPUT_FIRST_BLOCK_FADE_FRAMES: usize = 240;

/// **Content family** of an output source (input to the seam criterion, see
/// `ExtensionOwner::family`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ContentFamily {
    /// Host signal (passthrough / pending synthesis / ARA not in control).
    Passthrough,
    /// Raw capture tape (unprocessed).
    Raw,
    /// Computed processed result.
    Processed,
}

/// How a seam is handled. An enum rather than a boolean: with only fade-in / crossfade, two
/// treatments of the same material were forced into a 1.3 ms fade-in, still an audible jump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Seam {
    /// Different sources (either side is passthrough): fade the current result in, width
    /// `OUTPUT_DECLICK_FRAMES`.
    FadeIn,
    /// Version switch inside one family: crossfade, width `OUTPUT_DECLICK_FRAMES`.
    Crossfade,
    /// Two treatments of the same material (Raw <-> Processed): equal-power crossfade, 20 ms.
    WideCrossfade,
    /// The **first block** of a stream: no "tail of the previous output", fade in from zero.
    /// The old "output the first block unchanged" contract holds only for passthrough; our own
    /// content (Raw / Processed) starts at an arbitrary phase and would click (docs page).
    FirstBlock,
}

impl Seam {
    /// Diagnostic code (block ledger). Append-only: numbers that appeared in logs keep their
    /// meaning.
    pub(super) fn code(self) -> crate::render::click::SeamCode {
        match self {
            Self::FadeIn => crate::render::click::SeamCode::FadeIn,
            Self::Crossfade => crate::render::click::SeamCode::Crossfade,
            Self::WideCrossfade => crate::render::click::SeamCode::WideCrossfade,
            Self::FirstBlock => crate::render::click::SeamCode::FadeIn,
        }
    }

    /// Whether this fade uses equal-power weights (see `arm_seam`).
    pub(super) fn uses_equal_power(self) -> bool {
        matches!(self, Self::FadeIn | Self::WideCrossfade | Self::FirstBlock)
    }
}

/// Output seam state of one process stream (audio thread writes, lock-free). Kept per stream
/// because prefetch and realtime blocks arrive alternately; a shared tail would let one stream
/// take the other's "previous block" as its seam.
pub(super) struct OutputDeclickState {
    /// Last `DECLICK_HISTORY_FRAMES` frames of the previous block's output (f32 bit pattern).
    pub(super) tail: [Vec<AtomicU32>; 2],
    /// Old signal captured at the moment of a source switch, for cross-block fades (the first
    /// `fade_len` entries are valid).
    pub(super) fade_from: [Vec<AtomicU32>; 2],
    pub(super) fade_pos: AtomicU32,
    pub(super) fade_active: AtomicBool,
    /// Width of this fade (frames); 0 = never set (treated as `OUTPUT_DECLICK_FRAMES`).
    pub(super) fade_len: AtomicU32,
    /// Weight curve of this fade (`1` = equal power, `0` = linear); see
    /// `Seam::uses_equal_power`. Stored so every frame of a cross-block fade uses one curve.
    pub(super) fade_curve: AtomicU32,
    pub(super) last_token: AtomicU64,
    /// Whether this stream has output **at least one block**. `primed_kind == 0` cannot mean
    /// "never seen": `CaptureOutput::Untouched` encodes as 0 and is always the ARA arbitration
    /// result, so every ARA block would look like a "true first block".
    pub(super) primed: AtomicBool,
    /// **Kind** of this stream's previous output source (meaningless while `primed` is false).
    /// A true first block outputs unchanged, but "last pass ended on `Raw`, this first block is
    /// `Processed`" is still a source switch and must be declicked; only equal kinds let the
    /// first block pass unchanged.
    pub(super) primed_kind: AtomicU32,
}

impl Default for OutputDeclickState {
    fn default() -> Self {
        let zeros = || {
            (0..DECLICK_HISTORY_FRAMES)
                .map(|_| AtomicU32::new(0))
                .collect::<Vec<_>>()
        };
        Self {
            tail: [zeros(), zeros()],
            fade_from: [zeros(), zeros()],
            fade_pos: AtomicU32::new(0),
            fade_active: AtomicBool::new(false),
            fade_len: AtomicU32::new(0),
            fade_curve: AtomicU32::new(0),
            last_token: AtomicU64::new(0),
            primed: AtomicBool::new(false),
            primed_kind: AtomicU32::new(0),
        }
    }
}

/// **Coverage reading** of one layered copy (the audio thread writes, the same block reads).
/// An atomic cell per stream, reset per block, because the writer (`snapshot.rs`) and the
/// reader (`apply_output_declick`) are separated by a cross-module call.
#[derive(Default)]
pub(super) struct LayeredProbeCell {
    /// Frames in this block that **are not ours**.
    pub(super) uncovered: AtomicU32,
    /// Peak of the host input on those frames (`NaN` bit pattern = no uncovered frames).
    pub(super) input_peak: AtomicU32,
    /// Whether a coverage edge (flip between covered and uncovered) lies inside this block.
    pub(super) edge: AtomicBool,
    /// This block wrote the reading (otherwise the previous block's value would be read).
    pub(super) valid: AtomicBool,
}
