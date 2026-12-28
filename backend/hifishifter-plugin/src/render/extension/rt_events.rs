//! Audio-thread diagnostics without formatting or logging: the audio thread stores a plain
//! record into a fixed ring of atomics, a non-realtime reader (the session actor heartbeat)
//! formats and logs it.
//!
//! This is the multi-event sibling of the single `run end` slot in `processing_pass.rs`
//! (`ProcessingPass::end_run` + `take_pending_end_log`): payload words first, the slot's
//! `ready` flag last.
//!
//! Drop policy: when the ring is full the NEWEST event is dropped and counted (`dropped`), so
//! nothing allocates and old evidence is not overwritten under the reader. The reader reports
//! the count as one extra line.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/rt_events.md

use super::*;
use hifishifter_capture::alignment_tracker::{AlignmentState, AlignmentTracker};
use std::marker::PhantomData;

/// Payload words per record (word 0 is the record kind).
pub(crate) const RT_EVENT_WORDS: usize = 10;
/// Ring capacity. One pass boundary writes a handful of records; the heartbeat drains every
/// tick, so 32 only fills when the reader is stalled.
const RT_RING_CAPACITY: usize = 32;

/// A record that round-trips through plain `u64` words.
pub(crate) trait RtRecord: Sized {
    fn encode(&self) -> [u64; RT_EVENT_WORDS];
    fn decode(words: &[u64; RT_EVENT_WORDS]) -> Option<Self>;
}

struct RtSlot {
    ready: AtomicBool,
    words: [AtomicU64; RT_EVENT_WORDS],
}

/// Fixed-capacity MPSC ring of plain-atomic records. Producers (any audio thread) never
/// allocate, lock or format; one drain at a time.
pub(crate) struct RtEventRing<E> {
    slots: [RtSlot; RT_RING_CAPACITY],
    /// Next slot to claim (monotonic).
    head: AtomicU64,
    /// Next slot to read (monotonic); only the draining reader advances it.
    tail: AtomicU64,
    dropped: AtomicU64,
    draining: AtomicBool,
    _record: PhantomData<fn() -> E>,
}

impl<E> Default for RtEventRing<E> {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| RtSlot {
                ready: AtomicBool::new(false),
                words: std::array::from_fn(|_| AtomicU64::new(0)),
            }),
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            draining: AtomicBool::new(false),
            _record: PhantomData,
        }
    }
}

impl<E: RtRecord> RtEventRing<E> {
    /// Audio thread. Lock-free, allocation-free. Returns false when the ring is full (the
    /// record is dropped and counted).
    pub(crate) fn push(&self, event: &E) -> bool {
        let words = event.encode();
        let mut head = self.head.load(Ordering::Relaxed);
        loop {
            let tail = self.tail.load(Ordering::Acquire);
            if head.wrapping_sub(tail) >= RT_RING_CAPACITY as u64 {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            match self.head.compare_exchange_weak(
                head,
                head.wrapping_add(1),
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(current) => head = current,
            }
        }
        // The claimed slot is exclusively ours: the reader frees it (`ready = false`) before it
        // advances `tail`, and we saw `tail` advance past its previous occupant above.
        let slot = &self.slots[(head % RT_RING_CAPACITY as u64) as usize];
        for (cell, word) in slot.words.iter().zip(words) {
            cell.store(word, Ordering::Relaxed);
        }
        slot.ready.store(true, Ordering::Release);
        true
    }

    /// Non-realtime reader: hands every complete record to `sink` in push order and returns
    /// how many records were dropped since the last drain. A record still being written stops
    /// the drain (picked up next time). Concurrent drains do not overlap: the loser returns 0.
    pub(crate) fn drain(&self, mut sink: impl FnMut(E)) -> u64 {
        if self.draining.swap(true, Ordering::Acquire) {
            return 0;
        }
        loop {
            let tail = self.tail.load(Ordering::Relaxed);
            if tail == self.head.load(Ordering::Acquire) {
                break;
            }
            let slot = &self.slots[(tail % RT_RING_CAPACITY as u64) as usize];
            if !slot.ready.load(Ordering::Acquire) {
                break;
            }
            let mut words = [0_u64; RT_EVENT_WORDS];
            for (word, cell) in words.iter_mut().zip(&slot.words) {
                *word = cell.load(Ordering::Relaxed);
            }
            slot.ready.store(false, Ordering::Relaxed);
            self.tail.store(tail.wrapping_add(1), Ordering::Release);
            if let Some(event) = E::decode(&words) {
                sink(event);
            }
        }
        self.draining.store(false, Ordering::Release);
        self.dropped.swap(0, Ordering::AcqRel)
    }
}

// Log targets of the original call sites, kept so the written records are unchanged.
const PLAYBACK_TARGET: &str = "hifishifter_plugin::render::extension::playback";
const PASS_TARGET: &str = "hifishifter_plugin::render::extension::processing_pass";
const DROP_TARGET: &str = "hifishifter_plugin::render::extension::rt_events";

/// Which transition ended a pinned feed stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FeedEndReason {
    Transport,
    Reset,
}

/// State word of a `tape alignment` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum AlignmentLogState {
    Searching,
    Tracking,
    Locked,
    /// The block matched several places.
    Ambiguous,
}

impl AlignmentLogState {
    const ALL: [Self; 4] = [
        Self::Searching,
        Self::Tracking,
        Self::Locked,
        Self::Ambiguous,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Self::Searching => "searching",
            Self::Tracking => "tracking",
            Self::Locked => "locked",
            Self::Ambiguous => "ambiguous",
        }
    }
}

impl From<AlignmentState> for AlignmentLogState {
    fn from(state: AlignmentState) -> Self {
        match state {
            AlignmentState::Searching => Self::Searching,
            AlignmentState::Tracking => Self::Tracking,
            AlignmentState::Locked => Self::Locked,
        }
    }
}

/// How many zero hypotheses a line names; the rest are only counted.
const LOGGED_ZEROS: usize = 4;

/// The zero hypotheses of a tracker, or its locked zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AlignmentZeros {
    first: [i64; LOGGED_ZEROS],
    total: u8,
}

impl AlignmentZeros {
    pub(crate) fn of(tracker: &AlignmentTracker) -> Self {
        let mut zeros = Self::default();
        for candidate in tracker.candidates().iter().flatten() {
            zeros.add(candidate.zero);
        }
        if zeros.total == 0 {
            if let Some(locked) = tracker.locked() {
                zeros.add(locked.zero);
            }
        }
        zeros
    }

    fn add(&mut self, zero: i64) {
        if let Some(slot) = self.first.get_mut(usize::from(self.total)) {
            *slot = zero;
        }
        self.total = self.total.saturating_add(1);
    }

    fn render(self) -> String {
        let total = usize::from(self.total);
        let shown = total.min(LOGGED_ZEROS);
        if shown == 0 {
            return "-".to_owned();
        }
        let mut text = self.first[..shown]
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        if total > shown {
            text.push_str(&format!(",+{}", total - shown));
        }
        text
    }
}

fn stream_name(stream: i32) -> &'static str {
    ProcessStream::from_mode(stream).map_or("unknown", |stream| stream.as_str())
}

/// One diagnostic that used to be formatted and logged on the audio thread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum RtLogEvent {
    /// `[capture] feed begin kind=pinned ...`
    FeedBegin {
        raw: i64,
        tape_frames: u64,
        frames: u64,
        project_position: i64,
        anchor_source: u8,
        first_raw: i64,
        index_ready: bool,
    },
    /// `[capture] feed end ... reason=transport|reset`
    FeedEnd {
        reason: FeedEndReason,
        blocks: u64,
        frames: u64,
        first_raw: i64,
        last_raw: i64,
        passes: u64,
    },
    /// `[capture] tape alignment: ...`
    TapeAlignment {
        stream: i32,
        state: AlignmentLogState,
        candidates: u32,
        zeros: AlignmentZeros,
        support_frames: u32,
        frames_before: i64,
    },
    /// `[capture] tape alignment contradiction: ...`
    AlignmentContradiction {
        stream: i32,
        zero: i64,
        frames_before: i64,
        ncc_bits: u32,
    },
    /// `[capture] anchor confirm: ...`
    AnchorConfirm {
        stream: i32,
        zero: i64,
        support_blocks: u32,
        support_frames: u32,
        frames_before: i64,
        frames: u64,
        ncc_bits: u32,
        first_before: i64,
    },
    /// `[capture] pass begin ... kind=offline`
    OfflinePassBegin {
        run: u64,
        raw: i64,
        local: i64,
        frames: u64,
        same_run: bool,
    },
    /// `[capture] pass begin ... kind=frozen`
    FrozenPassBegin {
        run: u64,
        pass: u32,
        gap_ms: u64,
        raw: i64,
        local: i64,
        frames: u64,
        silent: bool,
        same_run: bool,
    },
    /// `[capture] render run N reached M passes` warning.
    RunPassCap { run: u64 },
}

const KIND_FEED_BEGIN: u64 = 1;
const KIND_FEED_END_TRANSPORT: u64 = 2;
const KIND_FEED_END_RESET: u64 = 3;
const KIND_TAPE_ALIGNMENT: u64 = 4;
const KIND_OFFLINE_PASS: u64 = 5;
const KIND_FROZEN_PASS: u64 = 6;
const KIND_RUN_CAP: u64 = 7;
const KIND_ALIGNMENT_CONTRADICTION: u64 = 8;
const KIND_ANCHOR_CONFIRM: u64 = 9;

impl RtRecord for RtLogEvent {
    fn encode(&self) -> [u64; RT_EVENT_WORDS] {
        let mut w = [0_u64; RT_EVENT_WORDS];
        match *self {
            Self::FeedBegin {
                raw,
                tape_frames,
                frames,
                project_position,
                anchor_source,
                first_raw,
                index_ready,
            } => {
                w[0] = KIND_FEED_BEGIN;
                w[1] = raw as u64;
                w[2] = tape_frames;
                w[3] = frames;
                w[4] = project_position as u64;
                w[5] = u64::from(anchor_source);
                w[6] = first_raw as u64;
                w[7] = u64::from(index_ready);
            }
            Self::FeedEnd {
                reason,
                blocks,
                frames,
                first_raw,
                last_raw,
                passes,
            } => {
                w[0] = match reason {
                    FeedEndReason::Transport => KIND_FEED_END_TRANSPORT,
                    FeedEndReason::Reset => KIND_FEED_END_RESET,
                };
                w[1] = blocks;
                w[2] = frames;
                w[3] = first_raw as u64;
                w[4] = last_raw as u64;
                w[5] = passes;
            }
            Self::TapeAlignment {
                stream,
                state,
                candidates,
                zeros,
                support_frames,
                frames_before,
            } => {
                w[0] = KIND_TAPE_ALIGNMENT;
                w[1] =
                    u64::from(stream as u32) | (state as u64) << 32 | u64::from(zeros.total) << 40;
                w[2] = u64::from(candidates) | u64::from(support_frames) << 32;
                w[3] = frames_before as u64;
                for (word, zero) in w[4..].iter_mut().zip(zeros.first) {
                    *word = zero as u64;
                }
            }
            Self::AlignmentContradiction {
                stream,
                zero,
                frames_before,
                ncc_bits,
            } => {
                w[0] = KIND_ALIGNMENT_CONTRADICTION;
                w[1] = u64::from(stream as u32);
                w[2] = zero as u64;
                w[3] = frames_before as u64;
                w[4] = u64::from(ncc_bits);
            }
            Self::AnchorConfirm {
                stream,
                zero,
                support_blocks,
                support_frames,
                frames_before,
                frames,
                ncc_bits,
                first_before,
            } => {
                w[0] = KIND_ANCHOR_CONFIRM;
                w[1] = u64::from(stream as u32);
                w[2] = zero as u64;
                w[3] = u64::from(support_blocks);
                w[4] = u64::from(support_frames);
                w[5] = frames_before as u64;
                w[6] = frames;
                w[7] = u64::from(ncc_bits);
                w[8] = first_before as u64;
            }
            Self::OfflinePassBegin {
                run,
                raw,
                local,
                frames,
                same_run,
            } => {
                w[0] = KIND_OFFLINE_PASS;
                w[1] = run;
                w[2] = raw as u64;
                w[3] = local as u64;
                w[4] = frames;
                w[5] = u64::from(same_run);
            }
            Self::FrozenPassBegin {
                run,
                pass,
                gap_ms,
                raw,
                local,
                frames,
                silent,
                same_run,
            } => {
                w[0] = KIND_FROZEN_PASS;
                w[1] = run;
                w[2] = u64::from(pass);
                w[3] = gap_ms;
                w[4] = raw as u64;
                w[5] = local as u64;
                w[6] = frames;
                w[7] = u64::from(silent);
                w[8] = u64::from(same_run);
            }
            Self::RunPassCap { run } => {
                w[0] = KIND_RUN_CAP;
                w[1] = run;
            }
        }
        w
    }

    fn decode(w: &[u64; RT_EVENT_WORDS]) -> Option<Self> {
        Some(match w[0] {
            KIND_FEED_BEGIN => Self::FeedBegin {
                raw: w[1] as i64,
                tape_frames: w[2],
                frames: w[3],
                project_position: w[4] as i64,
                anchor_source: w[5] as u8,
                first_raw: w[6] as i64,
                index_ready: w[7] != 0,
            },
            kind @ (KIND_FEED_END_TRANSPORT | KIND_FEED_END_RESET) => Self::FeedEnd {
                reason: if kind == KIND_FEED_END_TRANSPORT {
                    FeedEndReason::Transport
                } else {
                    FeedEndReason::Reset
                },
                blocks: w[1],
                frames: w[2],
                first_raw: w[3] as i64,
                last_raw: w[4] as i64,
                passes: w[5],
            },
            KIND_TAPE_ALIGNMENT => Self::TapeAlignment {
                stream: w[1] as u32 as i32,
                state: *AlignmentLogState::ALL.get(usize::from((w[1] >> 32) as u8))?,
                candidates: w[2] as u32,
                zeros: AlignmentZeros {
                    first: std::array::from_fn(|index| w[4 + index] as i64),
                    total: (w[1] >> 40) as u8,
                },
                support_frames: (w[2] >> 32) as u32,
                frames_before: w[3] as i64,
            },
            KIND_ALIGNMENT_CONTRADICTION => Self::AlignmentContradiction {
                stream: w[1] as u32 as i32,
                zero: w[2] as i64,
                frames_before: w[3] as i64,
                ncc_bits: w[4] as u32,
            },
            KIND_ANCHOR_CONFIRM => Self::AnchorConfirm {
                stream: w[1] as u32 as i32,
                zero: w[2] as i64,
                support_blocks: w[3] as u32,
                support_frames: w[4] as u32,
                frames_before: w[5] as i64,
                frames: w[6],
                ncc_bits: w[7] as u32,
                first_before: w[8] as i64,
            },
            KIND_OFFLINE_PASS => Self::OfflinePassBegin {
                run: w[1],
                raw: w[2] as i64,
                local: w[3] as i64,
                frames: w[4],
                same_run: w[5] != 0,
            },
            KIND_FROZEN_PASS => Self::FrozenPassBegin {
                run: w[1],
                pass: w[2] as u32,
                gap_ms: w[3],
                raw: w[4] as i64,
                local: w[5] as i64,
                frames: w[6],
                silent: w[7] != 0,
                same_run: w[8] != 0,
            },
            KIND_RUN_CAP => Self::RunPassCap { run: w[1] },
            _ => return None,
        })
    }
}

/// A formatted diagnostic, ready for a non-realtime thread to log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RtLogLine {
    pub(crate) level: log::Level,
    /// `log` target of the original call site.
    pub(crate) target: &'static str,
    /// `Some` = goes through the keyed rate limiter (`log_limiter::emit_limited_key`).
    pub(crate) limiter_key: Option<&'static str>,
    pub(crate) text: String,
}

impl RtLogLine {
    /// Writes the line to the log (non-realtime thread only).
    pub(crate) fn log(&self) {
        match self.limiter_key {
            Some(key) => {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    self.level,
                    key,
                    format_args!("{}", self.text),
                );
            }
            None => log::log!(target: self.target, self.level, "{}", self.text),
        }
    }
}

impl RtLogEvent {
    /// Formats the record (non-realtime thread). Text is byte-identical to the former inline
    /// `log::` calls.
    pub(crate) fn render(&self) -> RtLogLine {
        match *self {
            Self::FeedBegin {
                raw,
                tape_frames,
                frames,
                project_position,
                anchor_source,
                first_raw,
                index_ready,
            } => RtLogLine {
                level: log::Level::Info,
                target: PLAYBACK_TARGET,
                limiter_key: None,
                text: format!(
                    "[capture] feed begin kind=pinned raw={} tape={} frames={} project={} \
                     mapping={} anchor={} first_raw={} alignment_ready={}",
                    raw,
                    tape_frames,
                    frames,
                    format_project_position(project_position),
                    format_project_mapping(project_position),
                    format_anchor_source(anchor_source),
                    first_raw,
                    index_ready,
                ),
            },
            Self::FeedEnd {
                reason,
                blocks,
                frames,
                first_raw,
                last_raw,
                passes,
            } => RtLogLine {
                level: log::Level::Info,
                target: PLAYBACK_TARGET,
                limiter_key: None,
                text: match reason {
                    FeedEndReason::Transport => format!(
                        "[capture] feed end blocks={blocks} frames={frames} reason=transport first_raw={} last_raw={} passes={}",
                        first_raw, last_raw, passes,
                    ),
                    FeedEndReason::Reset => format!(
                        "[capture] feed end blocks={} frames={} reason=reset first_raw={} last_raw={} passes={}",
                        blocks, frames, first_raw, last_raw, passes,
                    ),
                },
            },
            Self::TapeAlignment {
                stream,
                state,
                candidates,
                zeros,
                support_frames,
                frames_before,
            } => RtLogLine {
                level: log::Level::Info,
                target: PLAYBACK_TARGET,
                limiter_key: None,
                text: format!(
                    "[capture] tape alignment: stream={} state={} candidates={} zeros={} support_frames={} frames_before={}",
                    stream_name(stream),
                    state.as_str(),
                    candidates,
                    zeros.render(),
                    support_frames,
                    frames_before,
                ),
            },
            Self::AlignmentContradiction {
                stream,
                zero,
                frames_before,
                ncc_bits,
            } => RtLogLine {
                level: log::Level::Info,
                target: PLAYBACK_TARGET,
                limiter_key: None,
                text: format!(
                    "[capture] tape alignment contradiction: stream={} zero={} frames_before={} ncc={:.3}",
                    stream_name(stream),
                    zero,
                    frames_before,
                    f32::from_bits(ncc_bits),
                ),
            },
            Self::AnchorConfirm {
                stream,
                zero,
                support_blocks,
                support_frames,
                frames_before,
                frames,
                ncc_bits,
                first_before,
            } => RtLogLine {
                level: log::Level::Info,
                target: PLAYBACK_TARGET,
                limiter_key: None,
                text: format!(
                    "[capture] anchor confirm: stream={} offset={} evidence=tape-index support_blocks={} support_frames={} frames_before={} frames={} ncc={:.3} first_evidence_before={} confirm_before={} reason=content",
                    stream_name(stream),
                    zero,
                    support_blocks,
                    support_frames,
                    frames_before,
                    frames,
                    f32::from_bits(ncc_bits),
                    first_before,
                    frames_before,
                ),
            },
            Self::OfflinePassBegin {
                run,
                raw,
                local,
                frames,
                same_run,
            } => RtLogLine {
                level: log::Level::Debug,
                target: PASS_TARGET,
                limiter_key: None,
                text: format!(
                    "[capture] pass begin run={} kind=offline raw={} local={} frames={} same_run={}",
                    run, raw, local, frames, same_run
                ),
            },
            Self::FrozenPassBegin {
                run,
                pass,
                gap_ms,
                raw,
                local,
                frames,
                silent,
                same_run,
            } => RtLogLine {
                level: log::Level::Debug,
                target: PASS_TARGET,
                limiter_key: None,
                text: format!(
                    "[capture] pass begin run={} pass={} gap_ms={} kind=frozen raw={} local={} frames={} silent={} same_run={}",
                    run, pass, gap_ms, raw, local, frames, silent, same_run
                ),
            },
            Self::RunPassCap { run } => RtLogLine {
                level: log::Level::Warn,
                target: PASS_TARGET,
                limiter_key: None,
                text: format!(
                    "[capture] render run {run} reached {RENDER_RUN_MAX_PASSES} passes; \
                     starting a new run (the continuation predicate is no longer trusted)"
                ),
            },
        }
    }
}

/// The "no project mapping" warning is rate limited to one line per 10 s anyway, so it uses a
/// latest-wins slot instead of ring entries: a stuck block would otherwise flood the ring at
/// block rate. `0` = nothing pending, else `1 + AnchorAbsence::code`.
pub(crate) fn encode_no_mapping(absence: AnchorAbsence) -> u8 {
    absence.code() + 1
}

/// Formats the pending "no project mapping" slot value (see [`encode_no_mapping`]).
pub(crate) fn render_no_mapping(code: u8) -> Option<RtLogLine> {
    let absence = AnchorAbsence::from_code(code.checked_sub(1)?);
    // The log level follows the reason, not the fact "no position" (see `AnchorAbsence`).
    let level = if absence.is_expected() {
        log::Level::Debug
    } else {
        log::Level::Warn
    };
    Some(RtLogLine {
        level,
        target: PLAYBACK_TARGET,
        limiter_key: Some("capture.no-project-mapping"),
        text: format!(
            "[capture] no project mapping for this block (reason={}); passing the host input \
             through instead of reading a snapshot at an unknown position",
            absence.as_str(),
        ),
    })
}

/// Line for events the ring had to drop since the last drain.
pub(crate) fn render_dropped(count: u64) -> RtLogLine {
    RtLogLine {
        level: log::Level::Warn,
        target: DROP_TARGET,
        limiter_key: None,
        text: format!(
            "[capture] realtime diagnostics ring was full; {count} event(s) dropped (newest first)"
        ),
    }
}

/// Anchor source used by this block (`none` = this block has no project position).
fn format_anchor_source(code: u8) -> &'static str {
    hifishifter_capture::project_map::AnchorSource::from_code(code)
        .map(|source| source.as_str())
        .unwrap_or("none")
}

/// Diagnostic spelling of a project position (`n/a` = map not published yet).
fn format_project_position(position: i64) -> String {
    if position == NO_POSITION {
        "n/a".to_owned()
    } else {
        position.to_string()
    }
}

/// Which mapping computed this project position.
fn format_project_mapping(project_position: i64) -> &'static str {
    if project_position == NO_POSITION {
        return "n/a";
    }
    hifishifter_capture::transport::capture_map_mode().as_str()
}

impl ExtensionOwner {
    /// Audio thread: queues a diagnostic for the heartbeat (no format, no log, no allocation).
    pub(crate) fn note_rt_event(&self, event: RtLogEvent) {
        self.rt_events.push(&event);
    }

    /// Audio thread: latest-wins "no project mapping" note (see [`encode_no_mapping`]).
    pub(crate) fn note_no_project_mapping(&self, absence: AnchorAbsence) {
        self.pending_no_mapping
            .store(encode_no_mapping(absence), Ordering::Release);
    }

    /// Non-realtime thread: hands every queued audio-thread diagnostic to `sink` as a formatted
    /// line (owner ring, processing-pass ring, then the no-mapping slot). The session actor
    /// heartbeat logs them via [`Self::flush_realtime_logs`].
    pub(crate) fn drain_realtime_logs(&self, mut sink: impl FnMut(RtLogLine)) {
        let dropped = self.rt_events.drain(|event| sink(event.render()))
            + self
                .processing_pass
                .events
                .drain(|event| sink(event.render()));
        if dropped > 0 {
            sink(render_dropped(dropped));
        }
        if let Some(line) = render_no_mapping(self.pending_no_mapping.swap(0, Ordering::AcqRel)) {
            sink(line);
        }
    }

    /// Non-realtime thread (session actor heartbeat): logs the queued audio-thread diagnostics.
    pub fn flush_realtime_logs(&self) {
        self.drain_realtime_logs(|line| line.log());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drained(ring: &RtEventRing<RtLogEvent>) -> (Vec<RtLogEvent>, u64) {
        let mut events = Vec::new();
        let dropped = ring.drain(|event| events.push(event));
        (events, dropped)
    }

    #[test]
    fn records_round_trip_in_push_order() {
        let ring = RtEventRing::<RtLogEvent>::default();
        let first = RtLogEvent::OfflinePassBegin {
            run: 3,
            raw: -5,
            local: 7,
            frames: 480,
            same_run: true,
        };
        let second = RtLogEvent::TapeAlignment {
            stream: 1,
            state: AlignmentLogState::Ambiguous,
            candidates: 7,
            zeros: AlignmentZeros {
                first: [-12, 99, i64::MIN, i64::MAX],
                total: 6,
            },
            support_frames: u32::MAX,
            frames_before: -480,
        };
        let third = RtLogEvent::AlignmentContradiction {
            stream: 0,
            zero: -5,
            frames_before: 960,
            ncc_bits: 0.5_f32.to_bits(),
        };
        let fourth = RtLogEvent::AnchorConfirm {
            stream: 0,
            zero: 768_000,
            support_blocks: 2,
            support_frames: 1_920,
            frames_before: 960,
            frames: 960,
            ncc_bits: 1.0_f32.to_bits(),
            first_before: -1,
        };
        assert!(ring.push(&first));
        assert!(ring.push(&second));
        assert!(ring.push(&third));
        assert!(ring.push(&fourth));
        assert_eq!(drained(&ring), (vec![first, second, third, fourth], 0));
        assert_eq!(drained(&ring), (Vec::new(), 0));
    }

    #[test]
    fn a_full_ring_keeps_the_oldest_records_and_counts_the_drops() {
        let ring = RtEventRing::<RtLogEvent>::default();
        for run in 0..(RT_RING_CAPACITY as u64 + 5) {
            ring.push(&RtLogEvent::RunPassCap { run });
        }
        let (events, dropped) = drained(&ring);
        assert_eq!(events.len(), RT_RING_CAPACITY);
        assert_eq!(events[0], RtLogEvent::RunPassCap { run: 0 });
        assert_eq!(dropped, 5);
        // The slots are reusable after a drain.
        assert!(ring.push(&RtLogEvent::RunPassCap { run: 99 }));
        assert_eq!(drained(&ring).0, vec![RtLogEvent::RunPassCap { run: 99 }]);
    }

    #[test]
    fn pushing_never_allocates() {
        let ring = RtEventRing::<RtLogEvent>::default();
        crate::test_allocator::begin();
        for run in 0..(RT_RING_CAPACITY as u64 * 2) {
            ring.push(&RtLogEvent::FrozenPassBegin {
                run,
                pass: 1,
                gap_ms: 2,
                raw: 3,
                local: 4,
                frames: 5,
                silent: true,
                same_run: false,
            });
        }
        assert_eq!(crate::test_allocator::end(), 0);
    }

    /// The text is parsed by humans and docs: pin every format against the former inline
    /// `log::` calls.
    #[test]
    fn rendered_lines_keep_the_former_formats() {
        let line = RtLogEvent::OfflinePassBegin {
            run: 2,
            raw: 500,
            local: 0,
            frames: 480,
            same_run: false,
        }
        .render();
        assert_eq!(line.level, log::Level::Debug);
        assert_eq!(
            line.text,
            "[capture] pass begin run=2 kind=offline raw=500 local=0 frames=480 same_run=false"
        );
        let line = RtLogEvent::FrozenPassBegin {
            run: 2,
            pass: 4,
            gap_ms: 120,
            raw: 500,
            local: 8,
            frames: 480,
            silent: true,
            same_run: true,
        }
        .render();
        assert_eq!(line.level, log::Level::Debug);
        assert_eq!(
            line.text,
            "[capture] pass begin run=2 pass=4 gap_ms=120 kind=frozen raw=500 local=8 frames=480 silent=true same_run=true"
        );
        let line = RtLogEvent::RunPassCap { run: 9 }.render();
        assert_eq!(line.level, log::Level::Warn);
        assert_eq!(
            line.text,
            "[capture] render run 9 reached 4096 passes; starting a new run (the continuation predicate is no longer trusted)"
        );
        let end = |reason| {
            RtLogEvent::FeedEnd {
                reason,
                blocks: 3,
                frames: 14_400,
                first_raw: 1_000,
                last_raw: 96_000,
                passes: 2,
            }
            .render()
        };
        assert_eq!(
            end(FeedEndReason::Transport).text,
            "[capture] feed end blocks=3 frames=14400 reason=transport first_raw=1000 last_raw=96000 passes=2"
        );
        assert_eq!(
            end(FeedEndReason::Reset).text,
            "[capture] feed end blocks=3 frames=14400 reason=reset first_raw=1000 last_raw=96000 passes=2"
        );
        let begin = |source: u8, project_position: i64| {
            RtLogEvent::FeedBegin {
                raw: 1_000,
                tape_frames: 0,
                frames: 4_800,
                project_position,
                anchor_source: source,
                first_raw: 1_000,
                index_ready: true,
            }
            .render()
        };
        let content = hifishifter_capture::project_map::AnchorSource::Content.code();
        let line = begin(content, NO_POSITION);
        assert_eq!(line.level, log::Level::Info);
        assert_eq!(
            line.text,
            "[capture] feed begin kind=pinned raw=1000 tape=0 frames=4800 project=n/a mapping=n/a \
             anchor=content first_raw=1000 alignment_ready=true"
        );
        let line = begin(0, 777);
        assert_eq!(
            line.text,
            format!(
                "[capture] feed begin kind=pinned raw=1000 tape=0 frames=4800 project=777 mapping={} \
                 anchor=none first_raw=1000 alignment_ready=true",
                hifishifter_capture::transport::capture_map_mode().as_str()
            )
        );
        let alignment = |zeros: &[i64]| {
            let mut logged = AlignmentZeros::default();
            zeros.iter().for_each(|zero| logged.add(*zero));
            RtLogEvent::TapeAlignment {
                stream: 0,
                state: AlignmentLogState::Tracking,
                candidates: zeros.len() as u32,
                zeros: logged,
                support_frames: 960,
                frames_before: 480,
            }
            .render()
            .text
        };
        assert_eq!(
            alignment(&[12, -34]),
            "[capture] tape alignment: stream=realtime state=tracking candidates=2 zeros=12,-34 \
             support_frames=960 frames_before=480"
        );
        assert!(alignment(&[]).contains(" zeros=- "));
        assert!(alignment(&[1, 2, 3, 4, 5, 6]).contains(" zeros=1,2,3,4,+2 "));
        assert_eq!(
            RtLogEvent::AlignmentContradiction {
                stream: 0,
                zero: 12,
                frames_before: 480,
                ncc_bits: 0.25_f32.to_bits(),
            }
            .render()
            .text,
            "[capture] tape alignment contradiction: stream=realtime zero=12 frames_before=480 ncc=0.250"
        );
        assert_eq!(
            RtLogEvent::AnchorConfirm {
                stream: 0,
                zero: 12,
                support_blocks: 2,
                support_frames: 1_920,
                frames_before: 960,
                frames: 960,
                ncc_bits: 1.0_f32.to_bits(),
                first_before: 0,
            }
            .render()
            .text,
            "[capture] anchor confirm: stream=realtime offset=12 evidence=tape-index support_blocks=2 \
             support_frames=1920 frames_before=960 frames=960 ncc=1.000 first_evidence_before=0 \
             confirm_before=960 reason=content"
        );
    }

    #[test]
    fn the_no_mapping_note_keeps_its_level_key_and_text() {
        assert!(render_no_mapping(0).is_none());
        let expected = |absence: AnchorAbsence, level| RtLogLine {
            level,
            target: PLAYBACK_TARGET,
            limiter_key: Some("capture.no-project-mapping"),
            text: format!(
                "[capture] no project mapping for this block (reason={}); passing the host input \
                 through instead of reading a snapshot at an unknown position",
                absence.as_str()
            ),
        };
        assert_eq!(
            render_no_mapping(encode_no_mapping(AnchorAbsence::Silent)),
            Some(expected(AnchorAbsence::Silent, log::Level::Debug))
        );
        assert_eq!(
            render_no_mapping(encode_no_mapping(AnchorAbsence::Mapping)),
            Some(expected(AnchorAbsence::Mapping, log::Level::Warn))
        );
    }
}
