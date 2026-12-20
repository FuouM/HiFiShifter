//! Block ledger of output seams: turns "a click" from a subjective description into a
//! decidable log line.
//!
//! The audio thread records each block's shape into a fixed ring (all atomics, no allocation,
//! no locks); a non-real-time thread scans it and prints suspicious blocks as `[click]` lines.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/click.md

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// Ring capacity: 256 blocks, about 2.7 s of history at 48 kHz / 512 frames.
pub(crate) const CLICK_RING: usize = 256;

/// Absolute step threshold (full scale = 1.0). 0.25 is a -12 dBFS single-sample jump, which
/// music almost never produces and the ear hears as a click; smaller steps fall to the
/// relative threshold.
const MAX_STEP_ABS: f32 = 0.25;

/// Relative threshold: a block step this many times the neighborhood median is suspicious
/// (a quiet passage can click at an absolute 0.05 and still be audible).
const MAX_STEP_RATIO: f32 = 8.0;

/// Maximum readings formatted per drain (the rest are only counted). The emitter merges
/// same-class readings into one line (`capture::log_click_report`), and a diagnostic that
/// silently swallows events is worse than none, so the cap is generous.
const REPORT_LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeamCode {
    None,
    /// Different source: the old signal is muted to 0 and the new one fades in.
    FadeIn,
    Crossfade,
    WideCrossfade,
    /// A **coverage edge** (the flip point "host original <-> processed result") fell inside
    /// this block, with no source switch. Kept separate from `FadeIn`: that one changes the
    /// **output source**, this one the coverage ownership **inside one source**.
    CoverageEdge,
}

impl SeamCode {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::None => 0,
            Self::FadeIn => 1,
            Self::Crossfade => 2,
            Self::WideCrossfade => 3,
            Self::CoverageEdge => 4,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::FadeIn => "fade-in",
            Self::Crossfade => "crossfade",
            Self::WideCrossfade => "wide",
            Self::CoverageEdge => "coverage-edge",
        }
    }
}

/// Class of one reading. A standalone enum because each output line must be filterable by
/// class and the summary line counts by class; both need the same single source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClickClass {
    Switch,
    Hole,
    Step,
    Envelope,
}

impl ClickClass {
    pub(crate) const ALL: [Self; 4] = [Self::Switch, Self::Hole, Self::Step, Self::Envelope];

    pub(crate) const COUNT: usize = Self::ALL.len();

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Switch => "switch",
            Self::Hole => "hole",
            Self::Step => "step",
            Self::Envelope => "envelope",
        }
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Switch => 0,
            Self::Hole => 1,
            Self::Step => 2,
            Self::Envelope => 3,
        }
    }
}

/// Shape reading of one output block (computed on the audio thread, passed to
/// [`ClickLedger::record`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct BlockSample {
    pub stream: u8,
    pub kind: u8,
    pub seam: SeamCode,
    pub fade_len: u32,
    pub frames: u32,
    pub first: f32,
    pub last: f32,
    /// Largest absolute difference of adjacent samples in the block (including the seam with
    /// the previous block's tail).
    pub max_step: f32,
    pub peak: f32,
    /// Peak of the host input over this block's **uncovered** frames (`NaN` = none uncovered).
    pub input_peak: f32,
    pub uncovered: u32,
    /// RMS of this block (both channels). Needed besides the step: a 20 ms equal-power
    /// transition is sample-continuous (`max_step` ~0.01) and only shows in the envelope.
    pub rms: f32,
    pub edge: bool,
    pub first_of_stream: bool,
    /// Project frame where this block **reads the snapshot** ([`NO_POSITION`] = unknown). The
    /// ledger records position because block numbers map to time only for strictly adjacent
    /// blocks (see the design notes).
    pub pos: i64,
    pub pos_sec: f32,
}

/// Sentinel for "position unknown" in the ledger; `i64::MIN` equals no valid project frame.
pub(crate) const NO_POSITION: i64 = i64::MIN;

#[derive(Default)]
struct Slot {
    seq: AtomicU64,
    stream: AtomicU32,
    kind: AtomicU32,
    seam: AtomicU32,
    fade_len: AtomicU32,
    frames: AtomicU32,
    first: AtomicU32,
    last: AtomicU32,
    max_step: AtomicU32,
    peak: AtomicU32,
    input_peak: AtomicU32,
    uncovered: AtomicU32,
    rms: AtomicU32,
    edge: AtomicBool,
    first_of_stream: AtomicBool,
    pos: AtomicI64,
    pos_sec: AtomicU32,
    jump: AtomicI64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RecordedBlock {
    pub seq: u64,
    pub sample: BlockSample,
    /// Difference (frames) from where the previous block should have continued; `0` = strictly
    /// adjacent. Cross-block criteria are meaningless for non-adjacent blocks, so this makes
    /// "can the ledger be read in order" an assertable fact.
    pub jump: i64,
}

pub(crate) struct ClickLedger {
    slots: Vec<Slot>,
    next: AtomicUsize,
    seq: AtomicU64,
    suspicious: AtomicU64,
    reported: AtomicU64,
    /// Per stream, where the next block should start (`NO_POSITION` = nothing recorded). Kept per
    /// stream because two streams are independent timelines (mixed, "jump" is always true).
    expected: [AtomicI64; 3],
}

impl Default for ClickLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl ClickLedger {
    /// Creates an empty ledger. **Non-real-time thread only** (it allocates the ring).
    pub(crate) fn new() -> Self {
        Self {
            slots: (0..CLICK_RING).map(|_| Slot::default()).collect(),
            next: AtomicUsize::new(0),
            seq: AtomicU64::new(0),
            suspicious: AtomicU64::new(0),
            reported: AtomicU64::new(0),
            expected: std::array::from_fn(|_| AtomicI64::new(NO_POSITION)),
        }
    }

    /// Records one block. **Audio thread**: atomics only, no allocation, no locks.
    pub(crate) fn record(&self, sample: BlockSample) {
        let index = self.next.fetch_add(1, Ordering::Relaxed) % CLICK_RING;
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let slot = &self.slots[index];
        slot.stream
            .store(u32::from(sample.stream), Ordering::Relaxed);
        slot.kind.store(u32::from(sample.kind), Ordering::Relaxed);
        slot.seam
            .store(u32::from(sample.seam.code()), Ordering::Relaxed);
        slot.fade_len.store(sample.fade_len, Ordering::Relaxed);
        slot.frames.store(sample.frames, Ordering::Relaxed);
        slot.first.store(sample.first.to_bits(), Ordering::Relaxed);
        slot.last.store(sample.last.to_bits(), Ordering::Relaxed);
        slot.max_step
            .store(sample.max_step.to_bits(), Ordering::Relaxed);
        slot.peak.store(sample.peak.to_bits(), Ordering::Relaxed);
        slot.input_peak
            .store(sample.input_peak.to_bits(), Ordering::Relaxed);
        slot.uncovered.store(sample.uncovered, Ordering::Relaxed);
        slot.rms.store(sample.rms.to_bits(), Ordering::Relaxed);
        slot.edge.store(sample.edge, Ordering::Relaxed);
        slot.first_of_stream
            .store(sample.first_of_stream, Ordering::Relaxed);
        let stream = usize::from(sample.stream).min(2);
        let expected = if sample.pos == NO_POSITION {
            NO_POSITION
        } else {
            sample.pos.saturating_add(i64::from(sample.frames))
        };
        let previous = self.expected[stream].swap(expected, Ordering::Relaxed);
        let jump = if sample.pos == NO_POSITION || previous == NO_POSITION {
            0
        } else {
            sample.pos.saturating_sub(previous)
        };
        slot.pos.store(sample.pos, Ordering::Relaxed);
        slot.pos_sec
            .store(sample.pos_sec.to_bits(), Ordering::Relaxed);
        slot.jump.store(jump, Ordering::Relaxed);
        // Write the sequence number last (Release): a reader seeing nonzero seq sees all fields.
        slot.seq.store(seq, Ordering::Release);
    }

    pub(crate) fn recorded(&self) -> Vec<RecordedBlock> {
        let mut out = Vec::with_capacity(CLICK_RING);
        for slot in &self.slots {
            let seq = slot.seq.load(Ordering::Acquire);
            if seq == 0 {
                continue;
            }
            out.push(RecordedBlock {
                seq,
                jump: slot.jump.load(Ordering::Relaxed),
                sample: BlockSample {
                    stream: slot.stream.load(Ordering::Relaxed) as u8,
                    kind: slot.kind.load(Ordering::Relaxed) as u8,
                    seam: seam_from_code(slot.seam.load(Ordering::Relaxed) as u8),
                    fade_len: slot.fade_len.load(Ordering::Relaxed),
                    frames: slot.frames.load(Ordering::Relaxed),
                    first: f32::from_bits(slot.first.load(Ordering::Relaxed)),
                    last: f32::from_bits(slot.last.load(Ordering::Relaxed)),
                    max_step: f32::from_bits(slot.max_step.load(Ordering::Relaxed)),
                    peak: f32::from_bits(slot.peak.load(Ordering::Relaxed)),
                    input_peak: f32::from_bits(slot.input_peak.load(Ordering::Relaxed)),
                    uncovered: slot.uncovered.load(Ordering::Relaxed),
                    rms: f32::from_bits(slot.rms.load(Ordering::Relaxed)),
                    edge: slot.edge.load(Ordering::Relaxed),
                    first_of_stream: slot.first_of_stream.load(Ordering::Relaxed),
                    pos: slot.pos.load(Ordering::Relaxed),
                    pos_sec: f32::from_bits(slot.pos_sec.load(Ordering::Relaxed)),
                },
            });
        }
        out.sort_by_key(|block| block.seq);
        out
    }

    #[cfg(test)]
    pub(crate) fn blocks(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn suspicious(&self) -> u64 {
        self.suspicious.load(Ordering::Acquire)
    }

    /// Drains the readings **not yet reported** (driven by a ~100 ms timer, so a cursor keeps
    /// one block from being printed over and over).
    ///
    /// Four classes, each answering a different question: `switch` (source switch / first
    /// block / coverage edge, always emitted), `envelope` (adjacent-block energy ratio), `step`
    /// (the original step criterion) and `hole` (signal -> near zero). Each reading carries
    /// `blamed` (see [blames_us]); only evidence of frames that are not ours raises it to WARN.
    pub(crate) fn drain_reports(&self) -> Vec<ClickReport> {
        let blocks = self.recorded();
        if blocks.is_empty() {
            return Vec::new();
        }
        let mut steps: Vec<f32> = blocks.iter().map(|b| b.sample.max_step).collect();
        steps.sort_by(|a, b| a.total_cmp(b));
        let median = steps[steps.len() / 2];
        let reported = self.reported.load(Ordering::Acquire);
        let mut out = Vec::new();
        let mut highest = reported;
        let mut counted = 0_u64;
        for (index, block) in blocks.iter().enumerate() {
            if block.seq <= reported {
                continue;
            }
            highest = highest.max(block.seq);
            let sample = &block.sample;
            // `switch`: source switch / first block / coverage edge; always emitted.
            let switching = sample.seam != SeamCode::None || sample.first_of_stream;
            if switching {
                counted += 1;
                out.push(report(
                    ClickClass::Switch,
                    sample.max_step,
                    format_block(block, median),
                    sample,
                ));
                continue;
            }
            if is_suspicious(sample.max_step, median) {
                counted += 1;
                out.push(report(
                    ClickClass::Step,
                    sample.max_step,
                    format_block(block, median),
                    sample,
                ));
                continue;
            }
            // `hole`: previous block had signal, this one collapsed to near zero. This class must
            // exist: `envelope_ratio` gives up at `rms <= 1e-5` and `is_suspicious` sees
            // `max_step == 0` for an all-zero block, so a real hole is invisible to both.
            if let Some(previous) = previous_peak(&blocks, index) {
                if previous >= HOLE_PREVIOUS_PEAK && sample.peak < previous * HOLE_RATIO {
                    counted += 1;
                    let severity = previous / sample.peak.max(1e-9);
                    out.push(report(
                        ClickClass::Hole,
                        severity,
                        format_block(block, median),
                        sample,
                    ));
                    continue;
                }
            }
            if let Some(ratio) = envelope_ratio(&blocks, index) {
                if !(ENVELOPE_MIN..=ENVELOPE_MAX).contains(&ratio) {
                    counted += 1;
                    let severity = ratio.max(1.0 / ratio.max(f32::MIN_POSITIVE));
                    out.push(report(
                        ClickClass::Envelope,
                        severity,
                        format!("ratio={ratio:.3} {}", format_block(block, median)),
                        sample,
                    ));
                }
            }
        }
        if out.is_empty() {
            return Vec::new();
        }
        self.reported.store(highest, Ordering::Release);
        self.suspicious.fetch_add(counted, Ordering::Relaxed);
        out.truncate(REPORT_LIMIT);
        out
    }
}

/// One reading waiting to be emitted.
pub(crate) struct ClickReport {
    pub class: ClickClass,
    /// Whether this one is **attributable to us** (see [blames_us]); it decides the level.
    pub blamed: bool,
    pub severity: f32,
    pub body: String,
}

fn report(class: ClickClass, severity: f32, body: String, sample: &BlockSample) -> ClickReport {
    ClickReport {
        class,
        blamed: blames_us(sample),
        severity,
        body,
    }
}

/// Whether this block is **attributable to us**: only coverage facts (`uncovered > 0` or a
/// coverage `edge` in the block) can be proven from the output waveform; everything else
/// stays below WARN (see the design notes).
fn blames_us(sample: &BlockSample) -> bool {
    sample.uncovered > 0 || sample.edge
}

/// **Healthy band** of the adjacent-block energy ratio (0.5 ~ 2.0, about +-6 dB); leaving it
/// means the block's energy was swapped.
const ENVELOPE_MIN: f32 = 0.5;
const ENVELOPE_MAX: f32 = 2.0;

/// Threshold for "the previous block really had signal" (full scale = 1.0); below it is a quiet
/// passage with nothing to "break".
const HOLE_PREVIOUS_PEAK: f32 = 0.01;

/// A block peak falling below this multiple of the previous block's is judged a hole (-34 dB).
const HOLE_RATIO: f32 = 0.02;

/// RMS ratio against **the previous block of the same stream** (`None` = nothing comparable).
/// Never compare across streams: the real-time and prefetch streams are not adjacent in time.
fn envelope_ratio(blocks: &[RecordedBlock], index: usize) -> Option<f32> {
    let current = &blocks.get(index)?.sample;
    if !(current.rms.is_finite() && current.rms > 1e-5) {
        return None;
    }
    let previous = blocks[..index]
        .iter()
        .rev()
        .find(|block| block.sample.stream == current.stream)?
        .sample;
    if !(previous.rms.is_finite() && previous.rms > 1e-5) {
        return None;
    }
    Some(current.rms / previous.rms)
}

/// Peak of the previous block on the same stream (`None` = nothing comparable). Per stream:
/// comparing across streams would read "the other stream just finished" as a hole.
fn previous_peak(blocks: &[RecordedBlock], index: usize) -> Option<f32> {
    let current = &blocks.get(index)?.sample;
    let previous = blocks[..index]
        .iter()
        .rev()
        .find(|block| block.sample.stream == current.stream)?
        .sample;
    previous.peak.is_finite().then_some(previous.peak)
}

/// Whether this block is suspicious. A **pure function**: the rule itself is pinned by tests.
pub(crate) fn is_suspicious(max_step: f32, median: f32) -> bool {
    if !max_step.is_finite() {
        return false;
    }
    if max_step > MAX_STEP_ABS {
        return true;
    }
    // With a zero median (all silence) use only the absolute threshold.
    median.is_finite() && median > 1e-6 && max_step > median * MAX_STEP_RATIO
}

fn position_text(pos_sec: f32) -> String {
    if pos_sec.is_finite() {
        format!("{pos_sec:.3}s")
    } else {
        "n/a".to_owned()
    }
}

fn seam_from_code(code: u8) -> SeamCode {
    match code {
        1 => SeamCode::FadeIn,
        2 => SeamCode::Crossfade,
        3 => SeamCode::WideCrossfade,
        4 => SeamCode::CoverageEdge,
        _ => SeamCode::None,
    }
}

/// Formats one block as the body of a line. Every field is printed because each one rules out
/// a mechanism (see the design notes).
fn format_block(block: &RecordedBlock, median: f32) -> String {
    let sample = block.sample;
    let input_peak = if sample.input_peak.is_finite() {
        format!("{:.4}", sample.input_peak)
    } else {
        "n/a".to_owned()
    };
    format!(
        "block={} at={} jump={} stream={} kind={} seam={} fade={} frames={} max_step={:.4} (median {:.4}) \
         peak={:.4} first={:.4} last={:.4} uncovered={} edge={} input_peak={} \
         first_of_stream={}",
        block.seq,
        position_text(block.sample.pos_sec),
        block.jump,
        sample.stream,
        sample.kind,
        sample.seam.name(),
        sample.fade_len,
        sample.frames,
        sample.max_step,
        median,
        sample.peak,
        sample.first,
        sample.last,
        sample.uncovered,
        sample.edge,
        input_peak,
        sample.first_of_stream,
    )
}

#[cfg(test)]
mod tests;
