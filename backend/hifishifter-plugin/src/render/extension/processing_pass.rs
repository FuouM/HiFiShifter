//! ProcessingPass: the local cursor for offline rendering and "frozen preview".
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/processing_pass.md
use super::*;
use hifishifter_capture::transport::SessionPhase;

/// Kind of processing pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum ProcessingKind {
    #[default]
    None,
    /// Explicit offline render (process_mode=2).
    Offline,
    /// Frozen preview (mode=0/1 + kPlaying=0 + fixed raw + continuous content).
    FrozenPreview,
}

impl ProcessingKind {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Offline => 1,
            Self::FrozenPreview => 2,
        }
    }

    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::None),
            1 => Some(Self::Offline),
            2 => Some(Self::FrozenPreview),
            _ => None,
        }
    }
}

/// Whether this pass is a render or realtime monitoring. `kOffline` alone is not enough (VEGAS
/// Render As does not set it). Any one of three observable criteria decides "render" for the
/// whole pass (same lifetime as `render_run`): feed speed (field: ~4,165x realtime vs 1x live),
/// feed length (`kPlaying` always 0 and more than 1 s fed), host flag (`is_offline` /
/// `setupProcessMode == 2`). See the design notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum CapturePassKind {
    #[default]
    Realtime,
    Render,
}

impl CapturePassKind {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Realtime => 0,
            Self::Render => 1,
        }
    }

    pub(crate) fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Render,
            _ => Self::Realtime,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Realtime => "realtime",
            Self::Render => "render",
        }
    }
}

/// Feed-speed threshold (x realtime) that judges a pass a render: live jitter stays under 2x,
/// so 4x can only come from a render not paced by wall clock (field: 4,165x).
pub(crate) const RENDER_SPEED_X: f64 = 4.0;

/// Sampling window (ms) of the speed criterion: too short amplifies per-block jitter, too long
/// delays the verdict.
const FEED_SPEED_WINDOW_MS: u64 = 250;

/// Feed length (s) that judges a pass a render; second criterion of `CapturePassKind`.
const RENDER_LENGTH_SEC: f64 = 1.0;

/// Behaviour switch for these criteria (`HFS_PASS_KIND=off` disables): a one-key fallback to
/// the old `kOffline`-only criterion, same discipline as `HFS_PINNED_FEED` / `HFS_RENDER_RUN`.
pub(crate) fn pass_kind_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        !std::env::var("HFS_PASS_KIND").is_ok_and(|value| value == "0" || value == "off")
    })
}

/// Phase of a preview pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum PreviewPhase {
    #[default]
    Idle,
    /// Entered at the first block; the cursor starts at 0 or the in-Event offset.
    Candidate,
    /// Confirmed after 0.75 s; the cursor is continuous.
    Active,
    /// `setProcessing(false)` / callback interruption: keep the cursor, await resume or quiet
    /// timeout.
    Suspended,
}

impl PreviewPhase {
    fn code(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Candidate => 1,
            Self::Active => 2,
            Self::Suspended => 3,
        }
    }

    fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Candidate,
            2 => Self::Active,
            3 => Self::Suspended,
            _ => Self::Idle,
        }
    }
}

/// Verdict for this block within the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProcessingBlock {
    pub(crate) kind: ProcessingKind,
    pub(crate) pass_id: u64,
    pub(crate) local_start: i64,
    /// Reserved: confirmation no longer shifts (always 0); the caller rolls back separately
    /// when a candidate is refuted.
    pub(crate) rebase_frames: i64,
    pub(crate) new_pass: bool,
}

/// Preview verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreviewDecision {
    /// Not a processing pass (candidates also use the realtime path, written by raw via
    /// HostClock).
    None,
    /// This block belongs to a processing pass.
    Block(ProcessingBlock),
}

/// Continuous duration (s) needed to confirm a preview.
pub(crate) const PREVIEW_CONFIRM_SEC: f64 = 0.75;

/// Minimum consecutive blocks for a preview candidate (against single-block jitter).
pub(crate) const PREVIEW_MIN_BLOCKS: u32 = 2;

/// Longest an unconfirmed, signal-less candidate is kept (s): after a stop the host keeps
/// sending silence, and without a cap the candidate would grow into an ever longer "preview";
/// past it, roll back to the raw domain and exit.
pub(crate) const PREVIEW_CANDIDATE_CAP_SEC: f64 = 1.5;

/// Continuous silence beyond this ends the preview (s).
pub(crate) const PREVIEW_SILENT_END_SEC: f64 = 2.0;

/// Tolerated consecutive "block-identical and non-zero" blocks; more is a stopped-host repeat.
pub(crate) const PREVIEW_REPEAT_TOLERANCE: u32 = 2;

/// Callback interruption beyond this ends the preview (ms). Non-audio thread only.
pub(crate) const PREVIEW_QUIET_MS: u64 = 2_000;

/// Idle cap of a render run (ms): silence beyond it after the last pass means the host stopped
/// doing the same thing; finish and drop the continuable tail. There is no wall-clock gap cap
/// (field chunks are 4 s apart, so a 2 s gap split one render into new runs); 30 s is longer
/// than a user pausing between renders. Play / edit / stop have their own explicit signals.
pub(crate) const RENDER_RUN_IDLE_MS: u64 = 30_000;

/// Maximum passes per run: a fallback so that a failing continuation test (e.g. the same
/// render twice with a pinned position) opens a new run with a Warn instead of continuing forever.
pub(crate) const RENDER_RUN_MAX_PASSES: u32 = 4_096;

/// Host-position tolerance between adjacent passes, in blocks. See R-run-1.
pub(crate) const RENDER_RUN_BLOCK_TOLERANCE: i64 = 2;

/// Tail of the previous render run: all inputs for judging whether a new pass continues it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderRunTail {
    /// Host position of the last block of the previous pass. VEGAS pins `projectTimeSamples`
    /// inside a chunk, so this equals the pass start position; continuity relies on that.
    pub(crate) raw_start: i64,
    /// Local cursor when the previous pass ended (= the next start).
    pub(crate) cursor_end: i64,
    /// Frames consumed by the previous pass. The next pass's host position should be exactly
    /// `raw_start + pass_frames` (the host advances by what it rendered): the only continuity
    /// criterion independent of rate, block size and chunk length.
    pub(crate) pass_frames: i64,
    /// Sample rate (rounded).
    pub(crate) sample_rate: u32,
    /// Frames of the previous pass's last block (tolerance scales with it).
    pub(crate) block_frames: i64,
}

/// **R-run-1 / R-run-2**: whether a new pass continues the previous render run. A pure
/// function because a wrong verdict repeats the first seconds of the rendered file. No wall
/// clock is involved: only position decides (chunk gaps, `setActive` loops and disk stalls are
/// not boundaries).
///
/// * no tail / sample rate changed => new run;
/// * host position pinned (same as the previous pass) => same run, the cursor keeps going
///   (R-run-2);
/// * position advanced by the previous pass's consumption (|delta - pass_frames| within
///   tolerance) => same run (R-run-1: how VEGAS chunks advance);
/// * any other jump (real seek / new render) => new run.
pub(crate) fn render_run_continues(
    tail: Option<RenderRunTail>,
    raw_start: i64,
    sample_rate: f64,
) -> bool {
    let Some(tail) = tail else { return false };
    let rate = sane_rate(sample_rate).round().max(1.0) as u32;
    if rate != tail.sample_rate {
        return false;
    }
    // R-run-2: position pinned: it lives entirely in the local cursor, so cursor continuity
    // is what keeps it correct.
    if raw_start == tail.raw_start {
        return true;
    }
    // R-run-1: host position advances by what the previous pass consumed.
    let expected = tail.raw_start.saturating_add(tail.pass_frames);
    let tolerance = tail
        .block_frames
        .saturating_mul(RENDER_RUN_BLOCK_TOLERANCE)
        .max(1);
    raw_start.saturating_sub(expected).abs() <= tolerance
}

/// High bits of the processing-pass epoch. `Capture::begin_transport_pass` compares epoch values
/// only; processing passes and `TransportSession` count separately and would collide from 1,
/// making a new pass look like the same one (skipping seal / pending clear). Pinning the high
/// bits separates the namespaces.
pub(crate) const PROCESSING_PASS_BIT: u64 = 0x8000_0000_0000_0000;

/// Sentinel for "unknown position" (same value as `stream::NO_POSITION`).
const NO_POSITION: i64 = i64::MIN;

fn now_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
        + 1
}

fn sane_rate(sample_rate: f64) -> f64 {
    if sample_rate.is_finite() && sample_rate > 0.0 {
        sample_rate
    } else {
        48_000.0
    }
}

/// Origin of a preview pass: only a sane `event_origin` is trusted, else the first block is
/// the origin (cursor = 0). A wrong origin must never leak to later realtime playback.
pub(crate) fn choose_preview_origin(
    event_origin: Option<i64>,
    first_raw: i64,
    music: Option<f64>,
    tempo: Option<f64>,
    rate: f64,
) -> i64 {
    match event_origin {
        Some(origin)
            if origin >= 0
                && first_raw >= origin
                && preview_origin_plausible(origin, first_raw, music, tempo, rate) =>
        {
            origin
        }
        _ => first_raw,
    }
}

/// Sanity of a preview origin: not project-level music time, at most 24 hours.
fn preview_origin_plausible(
    origin: i64,
    first_raw: i64,
    music: Option<f64>,
    tempo: Option<f64>,
    rate: f64,
) -> bool {
    if origin < 0 || first_raw < origin {
        return false;
    }
    let rate = sane_rate(rate);
    let offset = first_raw.saturating_sub(origin) as f64 / rate;
    if offset > 24.0 * 3600.0 {
        return false;
    }
    if let (Some(music), Some(tempo)) = (music, tempo) {
        if tempo.is_finite() && tempo > 0.0 {
            let expected = offset * tempo / 60.0;
            // Project-level music time far exceeds in-event beats: reject "origin says the event
            // is at 0 but the host reports project-level music time".
            if music > expected + 1000.0 && music > 1000.0 {
                return false;
            }
        }
    }
    true
}

/// How long stillness means "this preview ended" (ms). Two tiers share one criterion: 2 s with
/// no run active, `RENDER_RUN_IDLE_MS` while a run is open (field chunk gaps are 4 s, up to
/// 16.6 s).
pub(crate) fn preview_idle_limit(run_open: bool) -> u64 {
    if run_open {
        RENDER_RUN_IDLE_MS
    } else {
        PREVIEW_QUIET_MS
    }
}

/// Pure state of one processing pass (the audio thread only reads/writes atomics).
#[derive(Default)]
pub(crate) struct ProcessingPass {
    phase: AtomicU8,
    kind: AtomicU8,
    pass_id: AtomicU64,
    cursor_frames: AtomicI64,
    origin_raw: AtomicI64,
    first_raw: AtomicI64,
    sample_rate: AtomicU32,
    candidate_frames: AtomicU64,
    stable_blocks: AtomicU32,
    candidate_signal: AtomicBool,
    last_raw: AtomicI64,
    last_fingerprint: AtomicU64,
    fingerprint_valid: AtomicBool,
    last_mode: AtomicU8,
    last_at_ms: AtomicU64,
    repeat_run: AtomicU32,
    silent_frames: AtomicU64,
    suspended_phase: AtomicU8,
    /// Whether HostClock was already in the local (Event) domain when the candidate began, and
    /// its raw -> local offset. Stored because the domain may go Pending -> Project during the
    /// candidate; confirmation needs where the candidate blocks were really written.
    candidate_local: AtomicBool,
    candidate_offset: AtomicI64,
    // -- Render run (see render_run_continues) --
    /// Current run id (increments only for a new run).
    run_id: AtomicU64,
    /// Whether this pass continued the previous run.
    run_continues: AtomicBool,
    /// Tail of the previous run; see [`RenderRunTail`].
    run_tail_raw: AtomicI64,
    run_tail_cursor: AtomicI64,
    run_tail_rate: AtomicU32,
    run_tail_frames: AtomicI64,
    /// Frames consumed by the previous pass (expected displacement of the continuity test).
    run_tail_pass_frames: AtomicI64,
    /// Frames written by this run so far (only for the `run end` diagnostic line).
    render_run_frames: AtomicI64,
    /// Whether this run's first block exists, and its `(raw, local)`. Lets `run end ... frames=0`
    /// tell "run opened, nothing written" from "written but miscounted".
    run_first_seen: AtomicBool,
    run_first_raw: AtomicI64,
    run_first_local: AtomicI64,
    /// Frames of the latest block (the tail tolerance uses it).
    last_block_frames: AtomicI64,
    /// Local cursor at the start of this pass (written by `begin`). "Host advanced X frames"
    /// is the next block of the same render only if this pass consumed X frames too; both are
    /// relative to the pass start, so the start must be stored.
    pass_start_cursor: AtomicI64,
    /// Passes opened in the current run (bounded by `RENDER_RUN_MAX_PASSES`).
    run_passes: AtomicU32,
    /// Time of the previous `begin` (`gap_ms` diagnostic).
    last_begin_ms: AtomicU64,
    /// Interval since the previous `begin` (ms; `pass begin` diagnostic field).
    pass_gap_ms: AtomicU64,
    // -- Render or realtime monitoring (see `CapturePassKind`) --
    /// Verdict of this pass (`CapturePassKind::code`); once Render it never falls back.
    pass_kind: AtomicU8,
    /// Window start of the speed criterion (ms since process epoch; 0 = window not open).
    feed_window_started_ms: AtomicU64,
    /// Frames fed within this window.
    feed_window_frames: AtomicU64,
    /// Frames fed over the whole pass (length criterion and diagnostics).
    feed_total_frames: AtomicU64,
    /// Latest feed speed (x 100, i.e. `416500` = 4165x; 0 = not computed yet).
    feed_speed_x100: AtomicU64,
    // -- Pending slot of the `run end` line (audio thread writes atomics, a non-realtime
    // thread prints). Fields mirror the line; `pending_end_reason` is the publish sentinel and
    // is written LAST.
    /// Pending reason code (0 = none; see `end_reason_code`).
    pending_end_reason: AtomicU8,
    pending_end_run_id: AtomicU64,
    pending_end_passes: AtomicU32,
    pending_end_frames: AtomicI64,
    pending_end_first_seen: AtomicBool,
    pending_end_first_raw: AtomicI64,
    pending_end_first_local: AtomicI64,
    pending_end_ended_at: AtomicI64,
}

/// Behaviour switch of the render run (`HFS_RENDER_RUN=0` disables): on by default, and the
/// switch remains only for field comparison (it restores "every pass reads the snapshot from 0").
/// Cached in a `OnceLock`: getenv runs once on the audio thread, later calls are an atomic read.
pub(crate) fn render_run_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        !std::env::var("HFS_RENDER_RUN").is_ok_and(|value| value == "0" || value == "false")
    })
}

impl ProcessingPass {
    fn kind(&self) -> ProcessingKind {
        ProcessingKind::from_code(self.kind.load(Ordering::Acquire)).unwrap_or_default()
    }

    pub(crate) fn phase(&self) -> PreviewPhase {
        PreviewPhase::from_code(self.phase.load(Ordering::Acquire))
    }

    /// Candidate or active (`Suspended` does not count: it is not advancing).
    pub(crate) fn is_active(&self) -> bool {
        matches!(self.phase(), PreviewPhase::Candidate | PreviewPhase::Active)
    }

    /// This pass is a frozen preview (including `Suspended`).
    pub(crate) fn is_preview(&self) -> bool {
        self.kind() == ProcessingKind::FrozenPreview
    }

    pub(crate) fn is_suspended_preview(&self) -> bool {
        self.is_preview() && self.phase() == PreviewPhase::Suspended
    }

    pub(crate) fn is_offline(&self) -> bool {
        self.kind() == ProcessingKind::Offline && self.is_active()
    }

    #[cfg(test)]
    pub(crate) fn cursor_frames(&self) -> i64 {
        self.cursor_frames.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn origin_raw(&self) -> Option<i64> {
        let value = self.origin_raw.load(Ordering::Acquire);
        (value != NO_POSITION).then_some(value)
    }

    pub(crate) fn pass_id(&self) -> u64 {
        self.pass_id.load(Ordering::Acquire)
    }

    /// Current render run id (diagnostics).
    pub(crate) fn run_id(&self) -> u64 {
        self.run_id.load(Ordering::Acquire)
    }

    /// Whether this pass continued the previous render run (diagnostics; independent of the
    /// behaviour switch, always reflects the criterion).
    pub(crate) fn continues_render_run(&self) -> bool {
        self.run_continues.load(Ordering::Acquire)
    }

    /// Takes and clears the previous run's tail.
    fn take_run_tail(&self) -> Option<RenderRunTail> {
        let raw = self.run_tail_raw.swap(NO_POSITION, Ordering::AcqRel);
        if raw == NO_POSITION {
            return None;
        }
        Some(RenderRunTail {
            raw_start: raw,
            cursor_end: self.run_tail_cursor.load(Ordering::Acquire),
            pass_frames: self.run_tail_pass_frames.load(Ordering::Acquire),
            sample_rate: self.run_tail_rate.load(Ordering::Acquire),
            block_frames: self.run_tail_frames.load(Ordering::Acquire),
        })
    }

    /// Records this run's tail (chunk boundary: called on end / suspend). The next `begin`
    /// uses it to decide "next segment of the same run" vs "a new render"; a wrong verdict
    /// repeats the audio (cursor reset every time).
    fn record_run_tail(&self) {
        let raw = self.last_raw.load(Ordering::Acquire);
        if raw == NO_POSITION {
            // No block seen: no position to continue, record nothing.
            //
            // Also blocks half of the "same render twice" risk: a second render whose first
            // segment produced no block leaves no tail and never inherits the old cursor.
            return;
        }
        let cursor = self.cursor_frames.load(Ordering::Acquire);
        let start = self.pass_start_cursor.load(Ordering::Acquire);
        self.run_tail_raw.store(raw, Ordering::Release);
        self.run_tail_cursor.store(cursor, Ordering::Release);
        self.run_tail_pass_frames
            .store(cursor.saturating_sub(start), Ordering::Release);
        self.run_tail_rate
            .store(self.sample_rate.load(Ordering::Acquire), Ordering::Release);
        self.run_tail_frames.store(
            self.last_block_frames.load(Ordering::Acquire).max(1),
            Ordering::Release,
        );
    }

    /// Drops the continuable tail: the next `begin` opens a new run. Call on every "this render
    /// ended" signal (user stop / capture clear / playback rise / timeline edit / idle timeout),
    /// never on a chunk boundary (`setActive(false)` is one in VEGAS).
    pub(crate) fn invalidate_render_run(&self) {
        self.run_tail_raw.store(NO_POSITION, Ordering::Release);
        self.run_tail_pass_frames.store(0, Ordering::Release);
    }

    /// Whether the run is still open (a continuable tail exists or it is advancing).
    fn render_run_is_open(&self) -> bool {
        self.run_tail_raw.load(Ordering::Acquire) != NO_POSITION || self.is_active()
    }

    /// Ends this pass and declares the render finished (drops the tail + one attributable
    /// `run end`). `end()` means a chunk boundary, so termination needs its own entry. Audio
    /// thread: atomics only, no format!/log (`note_preview_block` reaches here when playback
    /// interrupts a frozen preview); the line is printed by `take_pending_end_log`.
    pub(crate) fn end_run(&self, reason: &'static str) {
        let code = Self::end_reason_code(reason);
        if code != 0 && (self.is_preview() || self.kind() == ProcessingKind::Offline) {
            // Store the readout first and the sentinel last: `take` goes by the sentinel.
            self.pending_end_run_id
                .store(self.run_id.load(Ordering::Acquire), Ordering::Release);
            self.pending_end_passes
                .store(self.run_passes.load(Ordering::Acquire), Ordering::Release);
            self.pending_end_frames.store(
                self.render_run_frames.load(Ordering::Acquire),
                Ordering::Release,
            );
            self.pending_end_first_seen.store(
                self.run_first_seen.load(Ordering::Acquire),
                Ordering::Release,
            );
            self.pending_end_first_raw.store(
                self.run_first_raw.load(Ordering::Acquire),
                Ordering::Release,
            );
            self.pending_end_first_local.store(
                self.run_first_local.load(Ordering::Acquire),
                Ordering::Release,
            );
            self.pending_end_ended_at.store(
                self.cursor_frames.load(Ordering::Acquire),
                Ordering::Release,
            );
            self.pending_end_reason.store(code, Ordering::Release);
        }
        self.end();
        self.invalidate_render_run();
        self.run_passes.store(0, Ordering::Release);
        self.render_run_frames.store(0, Ordering::Release);
        self.run_first_seen.store(false, Ordering::Release);
    }

    /// Transport encoding of the `run end` reason (0 = no pending line).
    fn end_reason_code(reason: &str) -> u8 {
        match reason {
            "play" => 1,
            "idle" => 2,
            "stop" => 3,
            _ => 0,
        }
    }

    fn end_reason_str(code: u8) -> &'static str {
        match code {
            1 => "play",
            2 => "idle",
            3 => "stop",
            _ => "unknown",
        }
    }

    /// Non-realtime thread: takes the pending `run end` line, or `None`. "idle"/"stop" callers
    /// are already off the audio thread; the "play" line is printed by the session actor
    /// heartbeat (a beat late is fine). Returns the line rather than logging so tests can assert
    /// it verbatim and the caller picks the level.
    pub(crate) fn take_pending_end_log(&self) -> Option<String> {
        let code = self.pending_end_reason.swap(0, Ordering::AcqRel);
        if code == 0 {
            return None;
        }
        // `first_block` and `ended_at` serve `frames=0`: whether the run ever wrote a block, and
        // where the cursor stopped.
        let first_block = if self.pending_end_first_seen.load(Ordering::Acquire) {
            format!(
                "{}:{}",
                self.pending_end_first_raw.load(Ordering::Acquire),
                self.pending_end_first_local.load(Ordering::Acquire)
            )
        } else {
            "none".to_string()
        };
        Some(format!(
            "[capture] run end id={} passes={} frames={} first_block={first_block} \
             ended_at_pass_local={} reason={}",
            self.pending_end_run_id.load(Ordering::Acquire),
            self.pending_end_passes.load(Ordering::Acquire),
            self.pending_end_frames.load(Ordering::Acquire),
            self.pending_end_ended_at.load(Ordering::Acquire),
            Self::end_reason_str(code),
        ))
    }

    /// Records the run's first block (first call only). A "seen" bit, not a sentinel: `raw` and
    /// `local` may legally be 0.
    fn note_run_first_block(&self, raw: i64, local: i64) {
        if self.run_first_seen.load(Ordering::Acquire) {
            return;
        }
        self.run_first_raw.store(raw, Ordering::Release);
        self.run_first_local.store(local, Ordering::Release);
        self.run_first_seen.store(true, Ordering::Release);
    }

    /// Non-audio-thread diagnostic readout: `(phase, origin, cursor)`.
    pub(crate) fn preview_state(&self) -> (u8, Option<i64>, i64) {
        let origin = self.origin_raw.load(Ordering::Acquire);
        (
            self.phase().code(),
            (origin != NO_POSITION).then_some(origin),
            self.cursor_frames.load(Ordering::Acquire),
        )
    }

    /// Explicit offline block (process_mode=2). Returns this block's local cursor.
    pub(crate) fn note_offline_block(
        &self,
        mode: i32,
        raw_start: i64,
        frames: usize,
        sample_rate: f64,
        pass_sequence: &AtomicU64,
    ) -> Option<ProcessingBlock> {
        let previous_mode = self
            .last_mode
            .swap(mode.clamp(0, 2) as u8, Ordering::AcqRel) as i32;
        if mode != 2 {
            if previous_mode == 2 && self.kind() == ProcessingKind::Offline {
                self.end();
            }
            return None;
        }
        let new_pass = !self.is_active() || self.kind() != ProcessingKind::Offline;
        if new_pass {
            self.begin_offline(raw_start, sample_rate, pass_sequence);
        }
        let position = self.cursor_frames.load(Ordering::Acquire);
        self.last_block_frames
            .store(frames as i64, Ordering::Release);
        // The tail needs it: offline blocks also have a "last block host position".
        self.last_raw.store(raw_start, Ordering::Release);
        if new_pass {
            log::debug!(
                "[capture] pass begin run={} kind=offline raw={} local={} frames={} same_run={}",
                self.run_id(),
                raw_start,
                position,
                frames,
                self.continues_render_run()
            );
        }
        self.note_run_first_block(raw_start, position);
        self.cursor_frames
            .fetch_add(frames as i64, Ordering::AcqRel);
        self.render_run_frames
            .fetch_add(frames as i64, Ordering::AcqRel);
        self.last_at_ms.store(now_ms(), Ordering::Release);
        Some(ProcessingBlock {
            kind: ProcessingKind::Offline,
            pass_id: self.pass_id(),
            local_start: position,
            rebase_frames: 0,
            new_pass: position == 0,
        })
    }

    /// Called once per realtime block: detects and advances the frozen preview. Must run BEFORE
    /// HostClock, else the mode=0 preview is taken by the realtime start window and freezes
    /// after 1 s without ever reaching here.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn note_preview_block(
        &self,
        mode: i32,
        raw_start: i64,
        frames: usize,
        sample_rate: f64,
        fingerprint: u64,
        silent: bool,
        playing: bool,
        allow_preview: bool,
        phase_before: SessionPhase,
        capture_started: bool,
        setup_mode: i32,
        event_origin: Option<i64>,
        music: Option<f64>,
        tempo: Option<f64>,
        clock_is_local: bool,
        clock_offset: i64,
        clock_pending: bool,
        pass_sequence: &AtomicU64,
    ) -> PreviewDecision {
        if frames == 0 || mode == 2 {
            return PreviewDecision::None;
        }
        let rate = sane_rate(sample_rate);
        let now = now_ms();
        let mut phase = self.phase();

        // -- Suspended: resume if raw/mode are unchanged, else give up --
        if phase == PreviewPhase::Suspended {
            let last_raw = self.last_raw.load(Ordering::Acquire);
            if (mode == 0 || mode == 1) && (last_raw == NO_POSITION || last_raw == raw_start) {
                phase = PreviewPhase::from_code(self.suspended_phase.load(Ordering::Acquire));
                if phase == PreviewPhase::Idle {
                    phase = PreviewPhase::Active;
                }
                self.phase.store(phase.code(), Ordering::Release);
                self.last_at_ms.store(now, Ordering::Release);
            } else {
                self.end();
                return PreviewDecision::None;
            }
        }

        // ── Candidate / Active ───────────────────────────────────────────
        if matches!(phase, PreviewPhase::Candidate | PreviewPhase::Active) {
            if playing || (mode != 0 && mode != 1) {
                // Host started real playback / changed processing mode: this render ended (not a
                // chunk boundary).
                self.end_run("play");
                return PreviewDecision::None;
            }
            let last_raw = self.last_raw.load(Ordering::Acquire);
            if last_raw != NO_POSITION && last_raw != raw_start {
                // Host position moved, two possibilities, only one ends the pass: an advance equal
                // to the frames this pass consumed is the next block of the same render (VEGAS
                // chunks advance like this), so the cursor keeps going; ending unconditionally
                // restarted every chunk at 0.
                if !self.position_progress_is_continuous(raw_start, frames) {
                    self.end();
                    return PreviewDecision::None;
                }
            }

            // Repeat tolerance: a 0.5 s unique loop played twice has non-identical adjacent
            // blocks; only truly block-identical stopped-host repeats accumulate.
            let previous_valid = self.fingerprint_valid.swap(true, Ordering::AcqRel);
            let previous = self.last_fingerprint.swap(fingerprint, Ordering::AcqRel);
            let same = previous_valid && previous == fingerprint;
            let repeat = if same && !silent {
                self.repeat_run.fetch_add(1, Ordering::AcqRel) + 1
            } else {
                self.repeat_run.store(0, Ordering::Release);
                0
            };
            if silent {
                self.silent_frames
                    .fetch_add(frames as u64, Ordering::AcqRel);
            } else {
                self.silent_frames.store(0, Ordering::Release);
            }
            if repeat > PREVIEW_REPEAT_TOLERANCE {
                self.end();
                return PreviewDecision::None;
            }

            if phase == PreviewPhase::Candidate {
                let stable = self.stable_blocks.fetch_add(1, Ordering::AcqRel) + 1;
                let prior = self.candidate_frames.load(Ordering::Acquire);
                let candidate = prior.saturating_add(frames as u64);
                self.candidate_frames.store(candidate, Ordering::Release);
                if !silent {
                    self.candidate_signal.store(true, Ordering::Release);
                }
                let confirm_frames = (rate * PREVIEW_CONFIRM_SEC).round().max(1.0) as u64;
                let cap_frames = (rate * PREVIEW_CANDIDATE_CAP_SEC).round().max(1.0) as u64;
                if stable >= PREVIEW_MIN_BLOCKS
                    && candidate >= confirm_frames
                    && self.candidate_signal.load(Ordering::Acquire)
                    && !clock_pending
                {
                    // Confirm: shift the raw segment already written back to the local domain
                    // in one go. Candidate blocks are written by HostClock by raw (Event pre-roll
                    // still goes through PendingAbsolute); the whole take shifts by -origin so the
                    // first candidate block lands at the cursor.
                    self.phase
                        .store(PreviewPhase::Active.code(), Ordering::Release);
                    let first_raw = self.first_raw.load(Ordering::Acquire);
                    let origin = self.origin_raw.load(Ordering::Acquire);
                    let origin = if origin == NO_POSITION {
                        first_raw
                    } else {
                        origin
                    };
                    let candidate_local = self.candidate_local.load(Ordering::Acquire);
                    let candidate_offset = self.candidate_offset.load(Ordering::Acquire);
                    // A continuing pass must not be reset to 0 by an origin-based recompute: if
                    // this pass resumed the previous run's cursor, the candidate's local start is
                    // that cursor; recomputing gives first_raw - origin (always 0 in a chunk).
                    let base = if self.continues_render_run() {
                        self.pass_start_cursor.load(Ordering::Acquire)
                    } else if candidate_local {
                        first_raw.saturating_add(candidate_offset)
                    } else {
                        first_raw.saturating_sub(origin)
                    }
                    .max(0);
                    let local = base.saturating_add(prior as i64);
                    self.note_run_first_block(raw_start, local);
                    self.cursor_frames
                        .store(local.saturating_add(frames as i64), Ordering::Release);
                    self.render_run_frames
                        .fetch_add(frames as i64, Ordering::AcqRel);
                    self.last_at_ms.store(now, Ordering::Release);
                    self.last_raw.store(raw_start, Ordering::Release);
                    return PreviewDecision::Block(ProcessingBlock {
                        kind: ProcessingKind::FrozenPreview,
                        pass_id: self.pass_id(),
                        local_start: local,
                        // No shift when the clock already writes local positions (raw - origin)
                        // in the Event domain; only candidates written by raw (Project / Pending)
                        // need -origin.
                        rebase_frames: if candidate_local { 0 } else { -origin },
                        new_pass: true,
                    });
                }
                if !clock_pending
                    && candidate > cap_frames
                    && !self.candidate_signal.load(Ordering::Acquire)
                {
                    // The candidate never had content: the host sends silent blocks while stopped.
                    self.end();
                    return PreviewDecision::None;
                }
                // The cursor is not written during the candidate: HostClock writes blocks by raw.
                self.last_at_ms.store(now, Ordering::Release);
                self.last_raw.store(raw_start, Ordering::Release);
                return PreviewDecision::None;
            }

            let silent_limit = (rate * PREVIEW_SILENT_END_SEC).round().max(1.0) as u64;
            if self.silent_frames.load(Ordering::Acquire) > silent_limit {
                self.end();
                return PreviewDecision::None;
            }

            let position = self.cursor_frames.load(Ordering::Acquire);
            self.note_run_first_block(raw_start, position);
            self.last_block_frames
                .store(frames as i64, Ordering::Release);
            self.cursor_frames
                .fetch_add(frames as i64, Ordering::AcqRel);
            self.render_run_frames
                .fetch_add(frames as i64, Ordering::AcqRel);
            self.last_at_ms.store(now, Ordering::Release);
            self.last_raw.store(raw_start, Ordering::Release);
            return PreviewDecision::Block(ProcessingBlock {
                kind: ProcessingKind::FrozenPreview,
                pass_id: self.pass_id(),
                local_start: position,
                rebase_frames: 0,
                new_pass: false,
            });
        }

        // -- Idle: candidate first block (no cursor write, the block still goes via HostClock) --
        if !allow_preview || playing || (mode != 0 && mode != 1) {
            return PreviewDecision::None;
        }
        let eligible = setup_mode == 2
            || phase_before == SessionPhase::Paused
            || (!capture_started && phase_before != SessionPhase::Rolling);
        if !eligible {
            return PreviewDecision::None;
        }
        let origin = choose_preview_origin(event_origin, raw_start, music, tempo, rate);
        let cursor = if clock_is_local {
            raw_start.saturating_add(clock_offset)
        } else {
            raw_start.saturating_sub(origin)
        }
        .max(0);
        self.begin_preview(
            origin,
            raw_start,
            rate,
            cursor,
            clock_is_local,
            clock_offset,
            pass_sequence,
        );
        // Evidence: one line per pass's first block (run id, verdict, host position, local start).
        log::debug!(
            "[capture] pass begin run={} pass={} gap_ms={} kind=frozen raw={} local={} frames={} silent={} same_run={}",
            self.run_id(),
            self.run_passes.load(Ordering::Acquire),
            self.pass_gap_ms.load(Ordering::Acquire),
            raw_start,
            self.cursor_frames.load(Ordering::Acquire),
            frames,
            silent,
            self.continues_render_run()
        );
        self.last_block_frames
            .store(frames as i64, Ordering::Release);
        self.candidate_signal.store(!silent, Ordering::Release);
        self.fingerprint_valid.store(true, Ordering::Release);
        self.last_fingerprint.store(fingerprint, Ordering::Release);
        if silent {
            self.silent_frames.store(frames as u64, Ordering::Release);
        }
        // The first block also counts toward candidate frames (`prior` = candidate frames before
        // this block at confirmation).
        self.candidate_frames
            .store(frames as u64, Ordering::Release);
        self.last_at_ms.store(now, Ordering::Release);
        PreviewDecision::None
    }

    /// Whether the host position advance equals the frames this pass consumed (= the next block
    /// of the same render). Consumption, not block count: VEGAS chunk lengths (0.5 / 0.79 / 2.25 s)
    /// and block sizes (1200 / 848) vary; the only invariant is that the host advances by what it
    /// just rendered.
    fn position_progress_is_continuous(&self, raw_start: i64, frames: usize) -> bool {
        // Holds only in Active: during the candidate HostClock writes by raw and the local cursor
        // does not advance, so "advance == consumption" is meaningless; any raw movement means
        // real transport started and the pass must end.
        if self.phase() != PreviewPhase::Active {
            return false;
        }
        let first = self.first_raw.load(Ordering::Acquire);
        if first == NO_POSITION {
            return false;
        }
        let progressed = raw_start.saturating_sub(first);
        let consumed = self
            .cursor_frames
            .load(Ordering::Acquire)
            .saturating_sub(self.pass_start_cursor.load(Ordering::Acquire));
        let tolerance = (frames as i64).max(1);
        progressed > 0 && progressed.saturating_sub(consumed).abs() <= tolerance
    }

    fn begin_offline(&self, origin_raw: i64, sample_rate: f64, pass_sequence: &AtomicU64) {
        self.begin(
            ProcessingKind::Offline,
            origin_raw,
            sample_rate,
            0,
            pass_sequence,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_preview(
        &self,
        origin_raw: i64,
        first_raw: i64,
        sample_rate: f64,
        cursor: i64,
        clock_is_local: bool,
        clock_offset: i64,
        pass_sequence: &AtomicU64,
    ) {
        self.begin(
            ProcessingKind::FrozenPreview,
            origin_raw,
            sample_rate,
            cursor,
            pass_sequence,
        );
        self.first_raw.store(first_raw, Ordering::Release);
        self.last_raw.store(first_raw, Ordering::Release);
        self.phase
            .store(PreviewPhase::Candidate.code(), Ordering::Release);
        self.silent_frames.store(0, Ordering::Release);
        self.candidate_local
            .store(clock_is_local, Ordering::Release);
        self.candidate_offset.store(clock_offset, Ordering::Release);
    }

    fn begin(
        &self,
        kind: ProcessingKind,
        origin_raw: i64,
        sample_rate: f64,
        cursor: i64,
        pass_sequence: &AtomicU64,
    ) {
        // -- Render run: is this pass a continuation of the previous render --
        //
        // The criterion is always computed (honest diagnostics); the behaviour follows
        // HFS_RENDER_RUN (see render_run_enabled; on by default, `=0` restores the old behaviour).
        let tail = self.take_run_tail();
        let mut continues = render_run_continues(tail, origin_raw, sample_rate);
        // Pass cap: when the criterion fails (e.g. the same render twice with a coincidentally
        // continuous position) a run must not continue forever; past `RENDER_RUN_MAX_PASSES`
        // open a new run and leave a Warn.
        if continues && self.run_passes.load(Ordering::Acquire) >= RENDER_RUN_MAX_PASSES {
            log::warn!(
                "[capture] render run {run} reached {RENDER_RUN_MAX_PASSES} passes; \
                 starting a new run (the continuation predicate is no longer trusted)",
                run = self.run_id.load(Ordering::Acquire)
            );
            continues = false;
        }
        self.run_continues.store(continues, Ordering::Release);
        let new_run = !continues;
        if new_run {
            self.run_id.fetch_add(1, Ordering::AcqRel);
            self.run_passes.store(0, Ordering::Release);
            self.render_run_frames.store(0, Ordering::Release);
            self.run_first_seen.store(false, Ordering::Release);
        }
        // R-run-2: within a run the local cursor keeps going, it does not restart from 0.
        let cursor = match (continues && render_run_enabled(), tail) {
            (true, Some(tail)) => tail.cursor_end,
            _ => cursor,
        };
        self.run_passes.fetch_add(1, Ordering::AcqRel);
        self.pass_start_cursor.store(cursor, Ordering::Release);
        // Diagnostics: pass index within the run and the gap since the previous pass.
        let begun = now_ms();
        let previous_begin = self.last_begin_ms.swap(begun, Ordering::AcqRel);
        self.pass_gap_ms.store(
            if previous_begin == 0 {
                0
            } else {
                begun.saturating_sub(previous_begin)
            },
            Ordering::Release,
        );
        let sequence = pass_sequence.fetch_add(1, Ordering::AcqRel) + 1;
        self.pass_id
            .store(PROCESSING_PASS_BIT | sequence, Ordering::Release);
        self.kind.store(kind.code(), Ordering::Release);
        self.origin_raw.store(origin_raw, Ordering::Release);
        self.first_raw.store(origin_raw, Ordering::Release);
        self.cursor_frames.store(cursor, Ordering::Release);
        self.candidate_frames.store(0, Ordering::Release);
        self.stable_blocks.store(1, Ordering::Release);
        self.candidate_signal.store(false, Ordering::Release);
        self.fingerprint_valid.store(false, Ordering::Release);
        self.repeat_run.store(0, Ordering::Release);
        self.silent_frames.store(0, Ordering::Release);
        self.last_raw.store(NO_POSITION, Ordering::Release);
        if sample_rate.is_finite() && sample_rate > 0.0 {
            self.sample_rate
                .store(sample_rate.round() as u32, Ordering::Release);
        }
        self.last_at_ms.store(now_ms(), Ordering::Release);
        // This pass's kind is judged from scratch: it is a whole-pass verdict and must not be
        // inherited from the previous stream.
        self.pass_kind
            .store(CapturePassKind::Realtime.code(), Ordering::Release);
        self.feed_window_started_ms.store(0, Ordering::Release);
        self.feed_window_frames.store(0, Ordering::Release);
        self.feed_total_frames.store(0, Ordering::Release);
        self.feed_speed_x100.store(0, Ordering::Release);
        // Offline starts at Active; the caller overrides a preview to Candidate.
        self.phase
            .store(PreviewPhase::Active.code(), Ordering::Release);
    }

    /// Whether this pass is a render or realtime monitoring.
    pub(crate) fn pass_kind(&self) -> CapturePassKind {
        CapturePassKind::from_code(self.pass_kind.load(Ordering::Acquire))
    }

    /// Latest feed speed (x realtime; `None` = not computed yet).
    pub(crate) fn feed_speed(&self) -> Option<f64> {
        let value = self.feed_speed_x100.load(Ordering::Acquire);
        (value > 0).then(|| value as f64 / 100.0)
    }

    /// Frames fed over this pass.
    pub(crate) fn feed_total_frames(&self) -> u64 {
        self.feed_total_frames.load(Ordering::Acquire)
    }

    /// Records feed progress and, with evidence, judges this pass a render. Audio-thread path
    /// for every block: atomics only; one division per 250 ms window, otherwise two `fetch_add`.
    pub(crate) fn note_feed_progress(
        &self,
        frames: u32,
        sample_rate: f64,
        offline: bool,
        playing: bool,
    ) {
        // Realtime playback is never a render; keep this first: with `kPlaying` = 1 a normal
        // buffering burst would otherwise be judged a render and mute output while recording.
        if playing && !offline {
            self.pass_kind
                .store(CapturePassKind::Realtime.code(), Ordering::Release);
            self.feed_window_started_ms.store(0, Ordering::Release);
            self.feed_window_frames.store(0, Ordering::Release);
            self.feed_total_frames.store(0, Ordering::Release);
            return;
        }
        if offline {
            self.pass_kind
                .store(CapturePassKind::Render.code(), Ordering::Release);
        }
        let frames = u64::from(frames);
        let total = self.feed_total_frames.fetch_add(frames, Ordering::AcqRel) + frames;
        let rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            48_000.0
        };
        // Second criterion, feed length: a `kPlaying`-always-0 stream beyond the 1 s start window
        // (real playback would raise kPlaying).
        if total as f64 > rate * RENDER_LENGTH_SEC {
            self.pass_kind
                .store(CapturePassKind::Render.code(), Ordering::Release);
        }
        // First criterion, feed speed: computed once when the window expires.
        let now = now_ms();
        let started = self.feed_window_started_ms.load(Ordering::Acquire);
        if started == 0 {
            self.feed_window_started_ms.store(now, Ordering::Release);
            self.feed_window_frames.store(frames, Ordering::Release);
            return;
        }
        let window_frames = self
            .feed_window_frames
            .fetch_add(frames, Ordering::AcqRel)
            .saturating_add(frames);
        let elapsed = now.saturating_sub(started);
        if elapsed < FEED_SPEED_WINDOW_MS {
            return;
        }
        let speed = window_frames as f64 / (elapsed as f64 / 1000.0) / rate;
        self.feed_speed_x100
            .store((speed * 100.0) as u64, Ordering::Release);
        if speed > RENDER_SPEED_X {
            self.pass_kind
                .store(CapturePassKind::Render.code(), Ordering::Release);
        }
        self.feed_window_started_ms.store(now, Ordering::Release);
        self.feed_window_frames.store(0, Ordering::Release);
    }

    /// `setProcessing(false)` / component deactivated: keeps cursor and origin.
    pub(crate) fn suspend(&self) {
        let phase = self.phase();
        if matches!(phase, PreviewPhase::Candidate | PreviewPhase::Active) {
            // Cursor and origin are kept on suspend and the tail still recorded: a chunk-gap
            // setProcessing(false) must not make the next begin think it is a fresh render.
            self.record_run_tail();
            self.suspended_phase.store(phase.code(), Ordering::Release);
            self.phase
                .store(PreviewPhase::Suspended.code(), Ordering::Release);
            self.last_at_ms.store(now_ms(), Ordering::Release);
        }
    }

    /// `setProcessing(true)` / component reactivated: back to the pre-suspend phase.
    pub(crate) fn resume(&self) {
        if self.phase() != PreviewPhase::Suspended {
            return;
        }
        let mut phase = PreviewPhase::from_code(self.suspended_phase.load(Ordering::Acquire));
        if phase == PreviewPhase::Idle {
            phase = PreviewPhase::Active;
        }
        self.phase.store(phase.code(), Ordering::Release);
        self.last_at_ms.store(now_ms(), Ordering::Release);
    }

    /// Non-audio thread: ends the preview once still long enough. Returns true when this call
    /// ended it (the caller should promote the current take and clear the clock). Two kinds of
    /// stillness: with no run active, 2 s (`PREVIEW_QUIET_MS`); with a run open (between chunks)
    /// `RENDER_RUN_IDLE_MS`, else one render splits into N segments with the cursor reset. The
    /// tail is dropped too, or the next render would inherit this cursor mid-file.
    pub(crate) fn end_if_quiet(&self) -> bool {
        if !self.is_preview() {
            return false;
        }
        let phase = self.phase();
        if phase == PreviewPhase::Idle {
            return false;
        }
        let last = self.last_at_ms.load(Ordering::Acquire);
        if last == 0 {
            return false;
        }
        let idle = now_ms().saturating_sub(last);
        if idle <= preview_idle_limit(self.render_run_is_open()) {
            return false;
        }
        self.end_run("idle");
        // Non-realtime thread: print the `run end` line now, not via the heartbeat.
        if let Some(line) = self.take_pending_end_log() {
            log::info!("{line}");
        }
        true
    }

    pub(crate) fn end(&self) {
        // Record the tail before clearing state: afterwards "can the next pass attach" is lost.
        self.record_run_tail();
        self.phase
            .store(PreviewPhase::Idle.code(), Ordering::Release);
        self.kind
            .store(ProcessingKind::None.code(), Ordering::Release);
        self.cursor_frames.store(0, Ordering::Release);
        self.origin_raw.store(NO_POSITION, Ordering::Release);
        self.first_raw.store(NO_POSITION, Ordering::Release);
        self.candidate_frames.store(0, Ordering::Release);
        self.stable_blocks.store(0, Ordering::Release);
        self.candidate_signal.store(false, Ordering::Release);
        self.fingerprint_valid.store(false, Ordering::Release);
        self.repeat_run.store(0, Ordering::Release);
        self.silent_frames.store(0, Ordering::Release);
        self.last_raw.store(NO_POSITION, Ordering::Release);
        self.last_mode.store(0, Ordering::Release);
        self.last_at_ms.store(0, Ordering::Release);
        self.suspended_phase.store(0, Ordering::Release);
        self.last_block_frames.store(0, Ordering::Release);
    }
}

impl ExtensionOwner {
    /// Records the process mode from setupProcessing.
    pub(crate) fn set_setup_process_mode(&self, mode: i32) {
        self.setup_process_mode.store(mode, Ordering::Release);
    }

    /// Process mode declared by the host (0 = realtime, 1 = prefetch, 2 = offline). Public: both
    /// formats align on it in diagnostics, and it is the only direct readout of whether offline
    /// preparation happened (shell tests assert `clap.render.set` reached the shared setup).
    pub fn setup_process_mode(&self) -> i32 {
        self.setup_process_mode.load(Ordering::Acquire)
    }

    /// Called once per process block: returns this block's local cursor when offline. Only for
    /// unbound instances (ARA offline rendering is driven by document/region and keeps the host's
    /// projectTimeSamples; Capture needs its own 0 origin). Takes format-neutral facts (project
    /// position / rate / process mode / frames) instead of a VST3 `ProcessContext`, so CLAP can use
    /// it (see `observe_input_block` in render_block.rs).
    pub(crate) fn note_offline_block(
        &self,
        raw_start: i64,
        sample_rate: f64,
        mode: i32,
        frames: usize,
    ) -> Option<i64> {
        if self.is_bound() || self.bound_once.load(Ordering::Acquire) {
            return None;
        }
        self.processing_pass
            .note_offline_block(mode, raw_start, frames, sample_rate, &self.pass_sequence)
            .map(|block| block.local_start)
    }

    /// Host stops processing: capture pauses, the processing pass ends, the transport clock freezes.
    pub(crate) fn note_processing_stopped(&self) {
        self.processing_pass.end();
        self.capture().set_preview_active(false);
        self.capture().pause();
        self.reset_transport_session("processing_stopped");
        if let Some(clock) = self.clock.get() {
            clock.freeze_transport();
            clock.clear_capture();
        }
    }

    /// Component deactivated: a preview is only suspended (cursor kept), other paths handled as
    /// stop-processing. The render run is NOT ended here: a VEGAS chunk boundary is one
    /// `setActive` cycle, so treating it as an end signal makes continuation impossible. Real
    /// end signals come from their own entries (playback rise, unexplained position jump, rate
    /// change, timeline edit, user stop, idle timeout).
    pub(crate) fn note_component_deactivated(&self) {
        if self.processing_pass.is_preview() {
            self.suspend_processing_preview("component_deactivated");
        } else {
            self.note_processing_stopped();
        }
    }

    /// Preview suspend: keeps cursor/origin/phase, freezes only take and UI. Must not go through
    /// `note_processing_stopped`: VEGAS non-realtime previews may call `setProcessing(false)`
    /// between 1 s chunks, and ending the pass would clear cursor and stream geometry ("only
    /// 1 s recorded").
    pub(crate) fn suspend_processing_preview(&self, reason: &str) {
        let _ = reason;
        self.processing_pass.suspend();
        self.capture().pause();
        if let Some(clock) = self.clock.get() {
            clock.hold_capture();
            clock.freeze_transport();
        }
    }

    /// Preview resume; true when a suspended preview was really resumed.
    pub(crate) fn resume_processing_preview(&self) -> bool {
        if !self.processing_pass.is_suspended_preview() {
            return false;
        }
        self.processing_pass.resume();
        self.capture().set_preview_active(true);
        true
    }

    /// Non-audio heartbeat: ends the preview and promotes after 2 s suspended/still. Public as
    /// part of the shared lifecycle sequence (called next to `capture().service()` in the
    /// `editor::session` actor heartbeat) so shell tests can reproduce stop behaviour.
    pub fn tick_preview_quiet(&self) {
        if !self.processing_pass.end_if_quiet() {
            return;
        }
        match self.capture().end_preview() {
            Ok(id) => {
                log::warn!("[capture] preview pass ended quietly; take {id} promoted");
                // The new take needs one synthesis; the actor heartbeat consumes this intent.
                self.render_wanted.store(true, Ordering::Release);
            }
            Err(error) => log::debug!("[capture] preview pass ended quietly: {error}"),
        }
        if let Some(clock) = self.clock.get() {
            clock.clear_capture();
        }
        self.reset_transport_session("preview_quiet");
    }

    /// Whether an offline/preview pass is active.
    pub(crate) fn offline_pass_active(&self) -> bool {
        self.processing_pass.is_active()
    }

    /// Whether a processing pass (candidate/active/suspended preview) occupies this instance.
    pub(crate) fn processing_pass_active(&self) -> bool {
        self.processing_pass.is_active() || self.processing_pass.is_suspended_preview()
    }

    /// Non-realtime thread: takes the pending `run end` line (session actor heartbeat). The
    /// "play" end happens on the audio thread (atomics only, see `ProcessingPass::end_run`); the
    /// actor is the only periodic reader independent of the window and off the audio thread.
    pub fn take_pending_run_end_log(&self) -> Option<String> {
        self.processing_pass.take_pending_end_log()
    }

    /// Whether this instance is currently in a frozen preview (including suspended).
    pub(crate) fn processing_pass_is_preview(&self) -> bool {
        self.processing_pass.is_preview()
    }

    /// User action (start/stop/cancel/clear capture) ends the current processing pass. Uses
    /// `end_run`, not `end`: a user stop is the clearest "render ended" signal, and `end()` leaves
    /// the tail for the next one (chunk-boundary semantics), so the next render would start mid-file.
    pub(crate) fn end_processing_pass(&self) {
        self.processing_pass.end_run("stop");
        // Non-realtime thread (user action): print the `run end` line now, not via the heartbeat.
        if let Some(line) = self.processing_pass.take_pending_end_log() {
            log::info!("{line}");
        }
        self.capture().set_preview_active(false);
    }

    /// Instance-level event origin (component state restore / first domain switch).
    pub(crate) fn event_origin_samples(&self) -> Option<i64> {
        // 0 is the "unknown" sentinel; the stored value is origin + 1 (origin may be 0).
        let value = self.event_origin_samples.load(Ordering::Acquire);
        (value != 0).then_some(value - 1)
    }

    /// Records the event origin. Confidence matters because the first value learned may be
    /// wrong (copy/paste of Event FX brings the previous origin, a misjudgement can write 0):
    /// `confidence = 2` (component state / confirmed domain switch) overwrites, `confidence = 1`
    /// writes only when fully unknown.
    pub(crate) fn note_event_origin(&self, origin: i64, confidence: u8) {
        if origin < 0 {
            return;
        }
        let current = self.event_origin_samples.load(Ordering::Acquire);
        let current_confidence = self.event_origin_confidence.load(Ordering::Acquire);
        if confidence >= 2 && current_confidence < 2 {
            self.event_origin_samples
                .store(origin.saturating_add(1), Ordering::Release);
            self.event_origin_confidence.store(2, Ordering::Release);
        } else if confidence == 1 && current == 0 {
            self.event_origin_samples
                .store(origin.saturating_add(1), Ordering::Release);
            self.event_origin_confidence.store(1, Ordering::Release);
        }
    }

    /// Whether "mode=0 + kPlaying=0 + fixed raw + continuous content" may be recognized as a
    /// frozen preview. Host identity is resolved in `Processor::create` / `setupProcessing`
    /// (wrapper hosts return unknown from `getName` in initialize). No generic fallback: the same
    /// shape in other hosts may be a stop/pre-roll, and a fallback would misjudge Track pre-roll as
    /// preview; it is open only for the VEGAS family and setup mode 2.
    pub(crate) fn capture_preview_allowed(&self) -> bool {
        if self.is_bound() || self.bound_once.load(Ordering::Acquire) {
            return false;
        }
        // Preview is a capture feature: unarmed recognition would let the pass take HostClock and
        // position publishing while recording nothing.
        if !self.capture().is_armed() {
            return false;
        }
        if self.setup_process_mode() == 2 {
            return true;
        }
        // Open only to the VEGAS family; see the doc comment above.
        crate::host_identity::is_vegas_family()
    }
}

#[cfg(test)]
mod tests;
