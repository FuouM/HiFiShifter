//! Locates an input block in the project by matching it against the dry material itself.
//!
//! Audio thread: [`locate`] does no allocation, no locking, no logging, and caps total
//! multiply-adds at [`PROBE_OPS`]; over budget it answers `Undecided(Busy)`.
//!
//! Design notes: docs/backend/hifishifter-capture/anchor_probe.md

use std::ops::Range;
use std::sync::Arc;
use std::sync::OnceLock;

/// Frames per envelope cell. Must be strictly below the host's smallest block length
/// (rationale in the design notes).
pub const HOP_FRAMES: u32 = 64;

pub const PROBE_MIN_FRAMES: usize = 512;

/// Blocks whose largest cell RMS is below this are not judged (-80 dBFS). Silence is its
/// own outcome (`ProbeReason::Silent`) and does not use up the chance.
pub const PROBE_MIN_RMS: f32 = 1e-4;

pub const PROBE_MIN_SCORE: f32 = 0.80;

pub const PROBE_MIN_MARGIN: f32 = 0.15;

/// Cap on envelope cells searched globally (about 5.5 minutes at hop 64); above it only the
/// two hypotheses are tested.
pub const PROBE_MAX_CELLS: usize = 262_144;

/// Multiply-add budget for one locate call (about 0.5-1 ms at 3 GHz).
pub const PROBE_OPS: u64 = 4_000_000;

/// Max cells per block (64 cells x 64 frames = 4096 frames). Fixed size: no audio-thread
/// allocation.
const MAX_BLOCK_CELLS: usize = 64;

/// Max frames of a block used in the comparison (`MAX_BLOCK_CELLS x HOP_FRAMES`).
const MAX_BLOCK_FRAMES: usize = MAX_BLOCK_CELLS * HOP_FRAMES as usize;

const MAX_CANDIDATES: usize = 64;

/// Coarse-search stride in cells (each cell already averages 64 frames; 4 cells = 256 frames).
const COARSE_STRIDE: usize = 4;

const REFINE_TOP: usize = 4;

/// Max window (frames) of the sample-level refinement.
const REFINE_WINDOW: usize = 960;

/// Sample view needed for refinement: envelope and samples must come from the same
/// generation of material. A trait because the envelope lives here and the samples live in the
/// format shell's `PlaybackSnapshot`.
pub trait TapeSamples: Send + Sync {
    /// Project frame of sample 0.
    fn origin(&self) -> i64;
    fn left(&self) -> &[f32];
    /// **Empty = same as the left plane** (storage form of mono material).
    fn right(&self) -> &[f32];
    /// Project-frame ranges that really belong to us (ascending, disjoint). Empty = all.
    fn covered(&self) -> &[Range<i64>];
}

/// Coarse envelope index of the material: one cell per `hop` frames, value = cell RMS
/// (stereo downmix). RMS rather than spectrum: see the design notes.
pub struct TapeEnvelope {
    pub hop: u32,
    /// **Project frame** of cell 0.
    pub origin: i64,
    pub frames: i64,
    /// `len = ceil(frames / hop)`.
    pub values: Box<[f32]>,
    /// Whether each cell lies **entirely** inside our material (same length as `values`).
    /// Precomputed so a hole is never mistaken for silent content.
    pub live: Box<[bool]>,
}

impl TapeEnvelope {
    /// Builds the envelope (**non-audio thread**: one O(n) scan, about 1 ms for 33 s).
    pub fn build(samples: &dyn TapeSamples) -> Option<TapeEnvelope> {
        let origin = samples.origin();
        let left = samples.left();
        let right = samples.right();
        let frames = if right.is_empty() {
            left.len()
        } else {
            left.len().min(right.len())
        };
        if frames == 0 {
            return None;
        }
        let hop = HOP_FRAMES as usize;
        let cells = frames.div_ceil(hop);
        let covered = samples.covered();
        let mut values = vec![0.0_f32; cells];
        let mut live = vec![false; cells];
        for index in 0..cells {
            let lo = index * hop;
            let hi = (lo + hop).min(frames);
            let mut sum = 0.0_f64;
            for sample in lo..hi {
                let l = f64::from(left[sample]);
                let r = if right.is_empty() {
                    l
                } else {
                    f64::from(right[sample])
                };
                let mono = (l + r) * 0.5;
                sum += mono * mono;
            }
            values[index] = (sum / (hi - lo).max(1) as f64).sqrt() as f32;
            live[index] = covered.is_empty()
                || (lo..hi).all(|sample| {
                    let frame = origin.saturating_add(sample as i64);
                    covered.iter().any(|range| range.contains(&frame))
                });
        }
        Some(TapeEnvelope {
            hop: HOP_FRAMES,
            origin,
            frames: frames as i64,
            values: values.into_boxed_slice(),
            live: live.into_boxed_slice(),
        })
    }

    /// Project frame to cell index (floors, correct for negatives).
    fn cell_of(&self, frame: i64) -> i64 {
        (frame - self.origin).div_euclid(i64::from(self.hop))
    }
}

/// Content locator for a feed stream: the envelope plus the samples of the same generation,
/// swapped together so they never disagree.
pub struct TapeProbe {
    pub envelope: Arc<TapeEnvelope>,
    pub samples: Arc<dyn TapeSamples>,
}

impl TapeProbe {
    pub fn new(samples: Arc<dyn TapeSamples>) -> Option<TapeProbe> {
        let envelope = Arc::new(TapeEnvelope::build(samples.as_ref())?);
        Some(TapeProbe { envelope, samples })
    }
}

/// A feed block plus its position in the feed domain.
#[derive(Clone, Copy, Debug)]
pub struct ProbeBlock<'a> {
    pub left: &'a [f32],
    pub right: &'a [f32],
    pub frames_before: i64,
}

impl ProbeBlock<'_> {
    fn frames(&self) -> usize {
        if self.right.is_empty() {
            self.left.len()
        } else {
            self.left.len().min(self.right.len())
        }
    }

    /// Sample `index` of the stereo downmix.
    fn mono(&self, index: usize) -> f32 {
        let left = self.left[index];
        let right = if self.right.is_empty() {
            left
        } else {
            self.right[index]
        };
        (left + right) * 0.5
    }
}

/// Result of one locate call. No "guess" tier: either `Content` or `Undecided` with a reason.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProbeVerdict {
    pub outcome: ProbeOutcome,
    /// **Project frame** of feed frame 0 (meaningful only for `Content`).
    pub offset: i64,
    /// Normalised correlation of the best candidate, in [-1, 1].
    pub score: f32,
    pub second: f32,
    /// `offset` implied by the runner-up (same domain, to compare the two answers).
    pub second_offset: i64,
    pub frames: usize,
}

impl ProbeVerdict {
    fn undecided(reason: ProbeReason, frames: usize) -> ProbeVerdict {
        ProbeVerdict {
            outcome: ProbeOutcome::Undecided(reason),
            offset: 0,
            score: 0.0,
            second: 0.0,
            second_offset: 0,
            frames,
        }
    }

    /// Why this call did not decide by content (`None` = it did).
    pub fn reason(&self) -> Option<ProbeReason> {
        match self.outcome {
            ProbeOutcome::Undecided(reason) => Some(reason),
            ProbeOutcome::Content => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeOutcome {
    Content,
    Undecided(ProbeReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeReason {
    Silent,
    Short,
    /// Material does not cover this span (a hole) or is shorter than one block.
    NoMaterial,
    /// Matched, but in more than one place (periodic material).
    Ambiguous,
    Busy,
}

impl ProbeReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Silent => "silent",
            Self::Short => "short",
            Self::NoMaterial => "no-material",
            Self::Ambiguous => "ambiguous",
            Self::Busy => "busy",
        }
    }
}

/// `HFS_CAPTURE_PROBE=off`: falls back to anchoring by the position rule only.
pub fn probe_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        !matches!(
            std::env::var("HFS_CAPTURE_PROBE")
                .ok()
                .as_deref()
                .map(str::trim),
            Some("off") | Some("0") | Some("false")
        )
    })
}

/// Best-candidate minimum score (`HFS_CAPTURE_PROBE_MIN` overrides it for field tuning).
pub fn probe_min_score() -> f32 {
    static MIN: OnceLock<f32> = OnceLock::new();
    *MIN.get_or_init(|| {
        std::env::var("HFS_CAPTURE_PROBE_MIN")
            .ok()
            .and_then(|value| value.trim().parse::<f32>().ok())
            .filter(|value| value.is_finite() && *value > 0.0 && *value <= 1.0)
            .unwrap_or(PROBE_MIN_SCORE)
    })
}

/// Compares the block point by point with the material to answer "where in the project is
/// feed frame 0?".
///
/// `hypotheses` are the two already-known answers (clip start, host-reported position); they
/// are tested first, then the bounded coarse search adds its top picks.
pub fn locate(
    block: &ProbeBlock<'_>,
    envelope: &TapeEnvelope,
    tape_left: &[f32],
    tape_right: &[f32],
    hypotheses: &[i64],
) -> ProbeVerdict {
    let hop = envelope.hop as usize;
    let available = block.frames().min(MAX_BLOCK_CELLS * hop);
    if available < PROBE_MIN_FRAMES {
        return ProbeVerdict::undecided(ProbeReason::Short, available);
    }
    let cells = available / hop;
    let mut block_cells = [0.0_f32; MAX_BLOCK_CELLS];
    let mut peak = 0.0_f32;
    for (index, cell) in block_cells.iter_mut().enumerate().take(cells) {
        let mut sum = 0.0_f64;
        for offset in 0..hop {
            let value = f64::from(block.mono(index * hop + offset));
            sum += value * value;
        }
        let rms = (sum / hop as f64).sqrt() as f32;
        *cell = rms;
        peak = peak.max(rms);
    }
    // NaN counts as "no signal": every comparison with NaN is false.
    if peak < PROBE_MIN_RMS || !peak.is_finite() {
        return ProbeVerdict::undecided(ProbeReason::Silent, cells * hop);
    }
    if envelope.values.len() < cells {
        return ProbeVerdict::undecided(ProbeReason::NoMaterial, cells * hop);
    }

    let window = cells * hop;
    let mut ops = 0_u64;
    // 1. Candidate cells: test the two known hypotheses first, then add the top picks of the
    //    bounded coarse search.
    let mut candidates = Candidates::new();
    for &hypothesis in hypotheses {
        let frame = hypothesis.saturating_add(block.frames_before);
        let cell = envelope.cell_of(frame);
        for delta in -1_i64..=1 {
            let candidate = cell + delta;
            if candidate < 0 {
                continue;
            }
            let candidate = candidate as usize;
            if candidate + cells <= envelope.values.len() {
                candidates.push(candidate);
            }
        }
    }
    if envelope.values.len() <= PROBE_MAX_CELLS {
        let mut top = [(f32::NEG_INFINITY, usize::MAX); REFINE_TOP];
        let limit = envelope.values.len() - cells;
        let mut cell = 0_usize;
        while cell <= limit {
            if ops > PROBE_OPS {
                return ProbeVerdict::undecided(ProbeReason::Busy, window);
            }
            ops = ops.saturating_add(cells as u64);
            if let Some(score) = score_at(envelope, &block_cells, cells, cell) {
                insert_top(&mut top, score, cell);
            }
            cell += COARSE_STRIDE;
        }
        // The coarse search only nominates: fill in +-1 cell around the top scores and leave
        // the decision to the sample-level check.
        for (score, centre) in top {
            if centre == usize::MAX || !score.is_finite() {
                continue;
            }
            let lo = centre.saturating_sub(COARSE_STRIDE);
            let hi = (centre + COARSE_STRIDE).min(limit);
            for cell in lo..=hi {
                candidates.push(cell);
            }
        }
    }

    // 2. The sample-level check is the criterion (cell-level scores only nominate; see the
    //    design notes).
    let mut ranking = Ranking::new(cells);
    for index in 0..candidates.len {
        if ops > PROBE_OPS {
            return ProbeVerdict::undecided(ProbeReason::Busy, window);
        }
        ops = ops.saturating_add(window as u64);
        let cell = candidates.cells[index];
        if let Some(score) = sample_score(block, envelope, tape_left, tape_right, cell, window) {
            ranking.push(score, cell);
        }
    }

    let second_offset = ranking
        .second
        .map_or(0, |(_, cell)| {
            envelope.origin.saturating_add(cell as i64 * hop as i64)
        })
        .saturating_sub(block.frames_before);
    let Some((best_score, best_cell)) = ranking.best else {
        return ProbeVerdict::undecided(ProbeReason::NoMaterial, window);
    };
    let second_score = ranking.second.map_or(0.0, |(score, _)| score.max(0.0));
    // Undecided still reports the best match: the `verdict=undecided` log line needs the
    // offset and scores for field tuning.
    let best_offset = envelope
        .origin
        .saturating_add(best_cell as i64 * hop as i64)
        .saturating_sub(block.frames_before);
    // 3. "Matches nowhere" (hole / swapped media) and "matches several places" (periodic
    //    material) are different conclusions and are reported separately.
    if best_score < probe_min_score() {
        return ProbeVerdict {
            outcome: ProbeOutcome::Undecided(ProbeReason::NoMaterial),
            offset: best_offset,
            score: best_score,
            second: second_score,
            second_offset,
            frames: window,
        };
    }
    if best_score - second_score < PROBE_MIN_MARGIN {
        return ProbeVerdict {
            outcome: ProbeOutcome::Undecided(ProbeReason::Ambiguous),
            offset: best_offset,
            score: best_score,
            second: second_score,
            second_offset,
            frames: window,
        };
    }

    // 4. Sample-level refinement: tighten the cell-level answer (+-64 frames) to one sample.
    let coarse = envelope
        .origin
        .saturating_add(best_cell as i64 * hop as i64);
    let refined = refine(
        block,
        envelope,
        tape_left,
        tape_right,
        coarse,
        window.min(REFINE_WINDOW),
        hop,
        &mut ops,
    );
    ProbeVerdict {
        outcome: ProbeOutcome::Content,
        offset: refined.saturating_sub(block.frames_before),
        score: best_score,
        second: second_score,
        second_offset,
        frames: window,
    }
}

/// Candidate cells (fixed size, no audio-thread allocation).
struct Candidates {
    cells: [usize; MAX_CANDIDATES],
    len: usize,
}

impl Candidates {
    fn new() -> Candidates {
        Candidates {
            cells: [usize::MAX; MAX_CANDIDATES],
            len: 0,
        }
    }

    fn push(&mut self, cell: usize) {
        if self.len >= MAX_CANDIDATES {
            return;
        }
        // Dedupe only the identical cell: +-1 cell is a different candidate (the sample-level
        // score collapses to 0 on a 64-frame shift).
        if self.cells[..self.len].contains(&cell) {
            return;
        }
        self.cells[self.len] = cell;
        self.len += 1;
    }
}

/// Sample-level normalised correlation at one candidate; out of range or in a hole => `None`.
fn sample_score(
    block: &ProbeBlock<'_>,
    envelope: &TapeEnvelope,
    tape_left: &[f32],
    tape_right: &[f32],
    cell: usize,
    window: usize,
) -> Option<f32> {
    let end = cell.checked_add(window.div_ceil(envelope.hop as usize))?;
    if end > envelope.values.len() {
        return None;
    }
    let first = cell.checked_mul(envelope.hop as usize)?;
    let last = first.checked_add(window)?;
    if last > tape_left.len() {
        return None;
    }
    if !envelope.live[cell..end].iter().all(|live| *live) {
        return None;
    }
    let mut block_mono = [0.0_f32; MAX_BLOCK_FRAMES];
    let mut tape_mono = [0.0_f32; MAX_BLOCK_FRAMES];
    for index in 0..window {
        block_mono[index] = block.mono(index);
        tape_mono[index] = if tape_right.is_empty() {
            tape_left[first + index]
        } else {
            (tape_left[first + index] + tape_right[first + index]) * 0.5
        };
    }
    Some(normalized(&block_mono[..window], &tape_mono[..window]))
}
/// Score ranking: best and runner-up must be at least one block length apart (neighbouring
/// cells are roundings of one answer, not a second match).
struct Ranking {
    best: Option<(f32, usize)>,
    second: Option<(f32, usize)>,
    separation: usize,
}

impl Ranking {
    fn new(separation: usize) -> Ranking {
        Ranking {
            best: None,
            second: None,
            separation,
        }
    }

    fn push(&mut self, score: f32, cell: usize) {
        if let Some((best_score, best_cell)) = self.best {
            if cell.abs_diff(best_cell) < self.separation {
                if score > best_score {
                    self.best = Some((score, cell));
                }
                return;
            }
        }
        match self.best {
            None => self.best = Some((score, cell)),
            Some((best_score, _)) if score > best_score => {
                self.second = self.best;
                self.best = Some((score, cell));
            }
            Some(_) => {
                if self.second.is_none_or(|(second, _)| score > second) {
                    self.second = Some((score, cell));
                }
            }
        }
    }
}

/// Keeps the top `REFINE_TOP` coarse-search results (descending, fixed size, no allocation).
fn insert_top(top: &mut [(f32, usize); REFINE_TOP], score: f32, cell: usize) {
    for index in 0..top.len() {
        if score > top[index].0 {
            for shift in (index + 1..top.len()).rev() {
                top[shift] = top[shift - 1];
            }
            top[index] = (score, cell);
            return;
        }
    }
}

/// Normalised correlation of one candidate cell; out of range or in a hole => `None`.
fn score_at(envelope: &TapeEnvelope, cells: &[f32], count: usize, cell: usize) -> Option<f32> {
    let end = cell.checked_add(count)?;
    if end > envelope.values.len() {
        return None;
    }
    if !envelope.live[cell..end].iter().all(|live| *live) {
        return None;
    }
    Some(normalized(cells, &envelope.values[cell..end]))
}

/// Normalised cross-correlation. The mean is subtracted so a DC offset between material and
/// input cannot lift every candidate's score and collapse the margin.
fn normalized(left: &[f32], right: &[f32]) -> f32 {
    let count = left.len().min(right.len());
    if count == 0 {
        return 0.0;
    }
    let mean_left = left[..count].iter().sum::<f32>() / count as f32;
    let mean_right = right[..count].iter().sum::<f32>() / count as f32;
    let mut dot = 0.0_f32;
    let mut var_left = 0.0_f32;
    let mut var_right = 0.0_f32;
    for index in 0..count {
        let a = left[index] - mean_left;
        let b = right[index] - mean_right;
        dot += a * b;
        var_left += a * a;
        var_right += b * b;
    }
    let denominator = (var_left * var_right).sqrt();
    if denominator <= f32::EPSILON {
        // 0, not 1: a constant envelope says nothing about position.
        0.0
    } else {
        dot / denominator
    }
}

/// Sample-level refinement: picks the sample position with the highest correlation within
/// +-`hop` frames of the cell-level answer.
#[allow(clippy::too_many_arguments)]
fn refine(
    block: &ProbeBlock<'_>,
    envelope: &TapeEnvelope,
    tape_left: &[f32],
    tape_right: &[f32],
    coarse: i64,
    window: usize,
    hop: usize,
    ops: &mut u64,
) -> i64 {
    if window == 0 {
        return coarse;
    }
    let tape_frames = if tape_right.is_empty() {
        tape_left.len()
    } else {
        tape_left.len().min(tape_right.len())
    } as i64;
    let mut best = coarse;
    let mut best_score = f32::NEG_INFINITY;
    let reach = hop as i64;
    for delta in -reach..=reach {
        let start = coarse.saturating_add(delta);
        // Point-by-point: block frame i <-> tape frame (start - origin + i).
        let base = start.saturating_sub(envelope.origin);
        if base < 0 || base.saturating_add(window as i64) > tape_frames {
            continue;
        }
        *ops = ops.saturating_add(window as u64);
        if *ops > PROBE_OPS {
            return best;
        }
        let base = base as usize;
        let mut dot = 0.0_f32;
        let mut var_block = 0.0_f32;
        let mut var_tape = 0.0_f32;
        let mut mean_block = 0.0_f32;
        let mut mean_tape = 0.0_f32;
        for index in 0..window {
            mean_block += block.mono(index);
            mean_tape += if tape_right.is_empty() {
                tape_left[base + index]
            } else {
                (tape_left[base + index] + tape_right[base + index]) * 0.5
            };
        }
        mean_block /= window as f32;
        mean_tape /= window as f32;
        for index in 0..window {
            let a = block.mono(index) - mean_block;
            let b = (if tape_right.is_empty() {
                tape_left[base + index]
            } else {
                (tape_left[base + index] + tape_right[base + index]) * 0.5
            }) - mean_tape;
            dot += a * b;
            var_block += a * a;
            var_tape += b * b;
        }
        let denominator = (var_block * var_tape).sqrt();
        if denominator <= f32::EPSILON {
            continue;
        }
        let score = dot / denominator;
        if score > best_score {
            best_score = score;
            best = start;
        }
    }
    best
}

#[cfg(test)]
mod tests;
