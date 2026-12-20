//! Metronome: clicks that follow the grid ruler and the Tempo Map.
//!
//! Design notes: docs/backend/hifishifter-kernel/metronome.md

use crate::sync::MutexExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwapOption;

use crate::rt_retirement::RetirementKeeper;

/// One click: `frame` is relative to project zero (output-device sample-rate domain, ascending);
/// `accent` = whether the click falls on a bar line (strong grid).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetronomeClick {
    pub frame: u64,
    pub accent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MetronomeMode {
    #[default]
    Grid,
    Beat,
    Bar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MetronomeSound {
    #[default]
    Click,
    Woodblock,
    Beep,
}

impl MetronomeSound {
    pub fn to_u8(self) -> u8 {
        match self {
            MetronomeSound::Click => 0,
            MetronomeSound::Woodblock => 1,
            MetronomeSound::Beep => 2,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => MetronomeSound::Woodblock,
            2 => MetronomeSound::Beep,
            _ => MetronomeSound::Click,
        }
    }
}

/// Metronome configuration (built on the command thread, read atomically on the RT side). The
/// subdivision mode is not here: the command layer pre-expands the click table per mode and RT
/// only consumes the table.
#[derive(Debug, Clone, Copy)]
pub struct MetronomeConfig {
    pub enabled: bool,
    /// 0..1 (mapped from the frontend's 0..100%).
    pub gain: f32,
    /// When off, all clicks use the non-accent timbre.
    pub accent_enabled: bool,
    pub sound: MetronomeSound,
}

/// RT shared state: the worker (command handling) writes, the audio callback reads. Lock-free.
pub struct MetronomeRt {
    enabled: AtomicBool,
    gain_bits: AtomicU32,
    accent_enabled: AtomicBool,
    sound: AtomicU8,
    /// Click-table generation: +1 on every `store_*` of schedule / config. The RT side drops
    /// residual tails across a swap, so old-table sound is cleared wholly and at once and never
    /// stacks with the new table's clicks.
    generation: AtomicU64,
    /// Click table (ascending). None = not built yet / project empty.
    schedule: ArcSwapOption<Vec<MetronomeClick>>,
    /// Staging area for replaced click tables: see [`crate::rt_retirement`]. Touched only by the
    /// publishing thread (the caller of `store_schedule`); the audio callback never reads it, so
    /// this `Mutex` is not on the realtime path.
    retired_schedules: Mutex<RetirementKeeper<Arc<Vec<MetronomeClick>>>>,
}

impl Default for MetronomeRt {
    fn default() -> Self {
        Self::new()
    }
}

impl MetronomeRt {
    pub fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            gain_bits: AtomicU32::new(0.5f32.to_bits()),
            accent_enabled: AtomicBool::new(true),
            sound: AtomicU8::new(MetronomeSound::default().to_u8()),
            generation: AtomicU64::new(0),
            schedule: ArcSwapOption::from_pointee(Vec::new()),
            retired_schedules: Mutex::new(RetirementKeeper::new(2)),
        }
    }

    pub fn store_config(&self, config: &MetronomeConfig) {
        // Store the payload first, then advance the generation (Release): RT that sees the new
        // generation sees the new config. Old tails are invalidated on timbre / gain change too.
        self.enabled
            .store(config.enabled, std::sync::atomic::Ordering::Relaxed);
        self.gain_bits
            .store(config.gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.accent_enabled
            .store(config.accent_enabled, std::sync::atomic::Ordering::Relaxed);
        self.sound
            .store(config.sound.to_u8(), std::sync::atomic::Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn store_schedule(&self, clicks: Arc<Vec<MetronomeClick>>) {
        // Store the table first, then advance the generation (Release): RT that sees the new
        // generation sees the new table, so old and new clicks never stack after a swap.
        //
        // Use `swap`, not `store`: `store` drops the old table on this thread while the audio
        // callback may still hold it, which would make the callback the last owner and destruct a
        // table of tens of thousands of clicks on the realtime thread. Hand the old table to the
        // staging area instead; see [`crate::rt_retirement`].
        let previous = self.schedule.swap(Some(clicks));
        if let Some(previous) = previous {
            self.retired_schedules.lock_or_recover().retire(previous);
        }
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn gain(&self) -> f32 {
        f32::from_bits(self.gain_bits.load(Ordering::Relaxed))
    }

    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    fn accent_enabled(&self) -> bool {
        self.accent_enabled.load(Ordering::Relaxed)
    }

    fn sound(&self) -> MetronomeSound {
        MetronomeSound::from_u8(self.sound.load(Ordering::Relaxed))
    }
}

// ─── RT synthesis ─────────────────────────────────────────────────────────────

/// Synthesis parameters of one timbre: fundamental + second-harmonic ratio + decay time constant.
#[derive(Debug, Clone, Copy)]
struct ClickTimbre {
    freq: f32,
    tau: f32,
    harm2: f32,
}

fn click_timbre(sound: MetronomeSound, accent: bool) -> ClickTimbre {
    match (sound, accent) {
        // Short click: high for accent, low for non-accent.
        (MetronomeSound::Click, true) => ClickTimbre {
            freq: 1800.0,
            tau: 0.012,
            harm2: 0.0,
        },
        (MetronomeSound::Click, false) => ClickTimbre {
            freq: 1200.0,
            tau: 0.012,
            harm2: 0.0,
        },
        // Wood block: shorter, with a little second harmonic for a "woody" feel.
        (MetronomeSound::Woodblock, true) => ClickTimbre {
            freq: 1900.0,
            tau: 0.008,
            harm2: 0.35,
        },
        (MetronomeSound::Woodblock, false) => ClickTimbre {
            freq: 1250.0,
            tau: 0.008,
            harm2: 0.35,
        },
        // Beep: long tail, two pitches.
        (MetronomeSound::Beep, true) => ClickTimbre {
            freq: 880.0,
            tau: 0.06,
            harm2: 0.2,
        },
        (MetronomeSound::Beep, false) => ClickTimbre {
            freq: 660.0,
            tau: 0.06,
            harm2: 0.2,
        },
    }
}

/// Tail-length cap (seconds) for the envelope decaying to 1e-4. 9.2·τ is already quiet enough
/// (−80 dB); the cap only guards extreme parameters. Beep (τ=0.06) needs 0.55 s to decay fully,
/// and a cap that is too low leaves an audible amplitude step at the tail (a truncation click).
const CLICK_MAX_TAIL_SEC: f32 = 0.6;

fn click_tail_frames(timbre: &ClickTimbre, sample_rate: u32) -> i64 {
    let tail = (timbre.tau * 9.21).clamp(0.001, CLICK_MAX_TAIL_SEC);
    (tail * sample_rate as f32).ceil() as i64
}

/// Peak amplitude factor: leaves stacking headroom; the final output still goes through `clamp11`.
const CLICK_PEAK: f32 = 0.8;

/// Cap on simultaneous click tails. The extreme case (1/64 grid @ 960 BPM ≈ 3.9 ms step, beep
/// tail 600 ms) gives about 150; beyond the cap the oldest tail is dropped.
const MAX_METRONOME_VOICES: usize = 64;

struct ActiveClick {
    start_frame: i64,
    end_frame: i64,
    timbre: ClickTimbre,
}

/// RT-local click-tail pool (one per audio-callback thread): carries tails across block boundaries.
pub struct MetronomeVoices {
    /// Click-table generation at the last mix; a mismatch clears tails (see [`Self::mix`]).
    generation: u64,
    /// Active tails (spawn order ascending by start_frame; not monotonic after a position rewind).
    active: Vec<ActiveClick>,
}

impl Default for MetronomeVoices {
    fn default() -> Self {
        Self {
            generation: 0,
            active: Vec::with_capacity(MAX_METRONOME_VOICES),
        }
    }
}

impl MetronomeVoices {
    /// Mixes the clicks sounding in block `[pos0, pos1)` into the stereo interleaved scratch.
    ///
    /// Same calling convention as `mix_into_scratch_stereo`: call only when `is_playing` and the
    /// snapshot is renderable (silent paths such as auto-pause do not click).
    pub fn mix(
        &mut self,
        scratch: &mut [f32],
        metro: &MetronomeRt,
        pos0: u64,
        pos1: u64,
        sample_rate: u32,
    ) {
        // ① Generation mismatch (click table / config swapped) → drop all residual tails of
        //    the old table, so old and new clicks never stack.
        let generation_at_entry = metro.generation();
        if generation_at_entry != self.generation {
            self.active.clear();
            self.generation = generation_at_entry;
        }

        // ② Unconditional pruning: remove every tail already past the high-water mark.
        let pos0_i64 = pos0 as i64;
        self.active.retain(|v| v.end_frame > pos0_i64);

        if !metro.enabled() {
            return;
        }
        let gain = metro.gain();
        if gain <= 1e-4 {
            return;
        }
        // ③ Read generation and click table as a pair (writer stores the table, then advances the
        //    generation, Release/Acquire): if the generation is unchanged across the window, that
        //    table belongs to that generation; if the table was swapped again (rare), re-read for
        //    the new generation and clear tails for it, never mixing a new table on an old
        //    generation with uncleared tails.
        let g1 = metro.generation();
        let mut schedule = metro.schedule.load_full();
        let mut generation = g1;
        if metro.generation() != g1 {
            generation = metro.generation();
            schedule = metro.schedule.load_full();
        }
        if generation != self.generation {
            self.active.clear();
            self.generation = generation;
        }
        let Some(schedule) = schedule else {
            return;
        };
        let schedule: &[MetronomeClick] = &schedule;

        // Spawn: clicks starting inside the block (schedule ascending; binary-search the start).
        let accent_enabled = metro.accent_enabled();
        let sound = metro.sound();
        let mut idx = schedule.partition_point(|c| c.frame < pos0);
        while idx < schedule.len() && schedule[idx].frame < pos1 {
            let click = &schedule[idx];
            let start = click.frame as i64;
            // ④ Start dedup: if this frame's tail is already pooled (position rewind / playhead
            //    jump re-covers the range), skip it; never start a second time.
            if !self.active.iter().any(|v| v.start_frame == start) {
                let accent = click.accent && accent_enabled;
                let timbre = click_timbre(sound, accent);
                let end = start + click_tail_frames(&timbre, sample_rate);
                if end > pos0_i64 {
                    if self.active.len() >= MAX_METRONOME_VOICES {
                        self.active.remove(0);
                    }
                    self.active.push(ActiveClick {
                        start_frame: start,
                        end_frame: end,
                        timbre,
                    });
                }
            }
            idx += 1;
        }
        if self.active.is_empty() {
            return;
        }

        // Overlay synthesis: closed-form samples at absolute phase, no cross-block phase state.
        let sr = sample_rate.max(1) as f32;
        let two_pi = std::f32::consts::TAU;
        let frames = (pos1 - pos0).min((scratch.len() / 2) as u64) as usize;
        for voice in &self.active {
            let from = voice.start_frame.max(pos0_i64);
            let to = voice.end_frame.min(pos1 as i64);
            for f in from..to {
                let off = (f - pos0_i64) as usize;
                if off >= frames {
                    break;
                }
                let t = (f - voice.start_frame) as f32 / sr;
                let env = (-t / voice.timbre.tau).exp();
                let w = two_pi * voice.timbre.freq * t;
                let s = w.sin() + voice.timbre.harm2 * (2.0 * w).sin();
                let amp = gain * CLICK_PEAK * env * s;
                let i = off * 2;
                scratch[i] += amp;
                scratch[i + 1] += amp;
            }
        }
    }
}

// ─── Click-table construction (command thread; mirrors frontend buildTempoGridLines) ─────

/// Tempo Map segment (mirrors the tempo-related fields of the frontend `tempoMapSegments`).
#[derive(Debug, Clone, Copy)]
pub struct MetroSegment {
    pub start_sec: f64,
    /// Segment end time (seconds) = next change-point position (last segment = expansion horizon).
    pub end_sec: f64,
    /// Seconds per beat (60 / BPM, BPM clamped to 10..960).
    pub sec_per_beat: f64,
    /// Beats per bar (numerator × 4 ÷ denominator; fractional allowed, e.g. 7/8 = 3.5).
    pub beats_per_bar: f64,
}

/// Project time signature → beats per bar without a Tempo Map. Matches the frontend
/// `buildTempoGridLines` no-Map branch: `beatsPerBarOf({ numerator, denominator: 4 })` = the
/// numerator (7/8 → bar step of 7 beats, as the time ruler's 7/8 bar lines).
fn project_bar_beats(beats_per_bar: u32) -> f64 {
    if beats_per_bar >= 1 {
        beats_per_bar as f64
    } else {
        4.0
    }
}

/// Builds the expanded segments from project BPM / Tempo Map.
///
/// - No Tempo Map: a single segment (project BPM + time signature, bar step = numerator, as in
///   the `buildTempoGridLines` no-Map branch), with the grid aligned globally from project zero.
/// - With a Tempo Map: one segment per change point; time signatures carry per
///   `effectiveTimeSignatures` (null follows the previous point, seed 4/4).
///   `normalize_tempo_map` already guarantees ascending, de-duplicated points with the first at
///   0 and an explicit time signature; defensive normalization is still done here.
pub fn build_tempo_segments(
    bpm: f64,
    tempo_map: Option<&[crate::state::TempoPointData]>,
    project_beats_per_bar: u32,
    _project_denominator: u32,
    end_sec: f64,
) -> Vec<MetroSegment> {
    let end_sec = if end_sec.is_finite() && end_sec > 0.0 {
        end_sec
    } else {
        0.0
    };
    let fallback_spb = 60.0 / bpm.clamp(10.0, 960.0).max(1.0);
    let fallback_bpb = project_bar_beats(project_beats_per_bar);

    let Some(points) = tempo_map else {
        if end_sec <= 0.0 {
            return Vec::new();
        }
        return vec![MetroSegment {
            start_sec: 0.0,
            end_sec,
            sec_per_beat: fallback_spb,
            beats_per_bar: fallback_bpb,
        }];
    };

    // Defensive normalization (same contract as normalize_tempo_map / normalizeTempoMap):
    // ascending, de-duplicated (< 1e-6), first point pinned at 0.
    let mut points: Vec<crate::state::TempoPointData> = points.to_vec();
    points.sort_by(|a, b| {
        a.position_sec
            .partial_cmp(&b.position_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    points.dedup_by(|a, b| (a.position_sec - b.position_sec).abs() < 1e-6);
    if points.is_empty() {
        return Vec::new();
    }
    if points[0].position_sec > 1e-9 {
        // First point not at 0: add a project base point per the normalize contract (BPM =
        // project BPM, time signature 4/4, the same as the DEFAULT_TIME_SIGNATURE carry seed).
        points.insert(
            0,
            crate::state::TempoPointData {
                id: String::new(),
                position_sec: 0.0,
                bpm: bpm.clamp(10.0, 960.0),
                numerator: Some(4),
                denominator: Some(4),
                scale: None,
            },
        );
    }

    // Expand per segment: time-signature carry (null follows the previous point, seed 4/4,
    // mirrors `effectiveTimeSignatures` / `effective_time_signature_at`).
    let mut segments: Vec<MetroSegment> = Vec::with_capacity(points.len());
    let mut carry: (u32, u32) = (4, 4);
    for (i, point) in points.iter().enumerate() {
        if let (Some(n), Some(d)) = (point.numerator, point.denominator) {
            carry = (n.clamp(1, 32), d);
        }
        let start_sec = point.position_sec.max(0.0);
        if start_sec > end_sec + 1e-9 {
            break;
        }
        let seg_end = match points.get(i + 1).map(|p| p.position_sec) {
            Some(next) if next.is_finite() => next.min(end_sec),
            _ => end_sec,
        };
        let seg_end = seg_end.max(start_sec);
        let point_bpm = if point.bpm.is_finite() {
            point.bpm.clamp(10.0, 960.0)
        } else {
            120.0
        };
        let bpb = carry.0 as f64 * 4.0 / carry.1.max(1) as f64;
        segments.push(MetroSegment {
            start_sec,
            end_sec: seg_end,
            sec_per_beat: 60.0 / point_bpm,
            beats_per_bar: bpb.max(1.0),
        });
        if start_sec >= end_sec {
            break;
        }
    }
    segments
}

/// Mirrors the frontend `gridStepBeats` (frontend/src/components/layout/timeline/grid.ts): base
/// values in beats (1 beat = quarter note), dotted ×1.5, triplet ×2/3.
pub fn grid_step_beats(grid: &str) -> Option<f64> {
    let (base_part, suffix) = match grid.rfind(['d', 't']) {
        Some(idx) if idx > 1 => (&grid[..idx], &grid[idx..]),
        _ => (grid, ""),
    };
    let base = match base_part {
        "1/1" => 4.0,
        "1/2" => 2.0,
        "1/4" => 1.0,
        "1/8" => 0.5,
        "1/16" => 0.25,
        "1/32" => 0.125,
        "1/64" => 0.0625,
        _ => return None,
    };
    let mult = match suffix {
        "d" => 1.5,
        "t" => 2.0 / 3.0,
        _ => 1.0,
    };
    let step: f64 = base * mult;
    (step.is_finite() && step > 0.0).then_some(step)
}

/// Expands the click table from segments + step (ascending, with accent marks).
///
/// Local alignment per segment; clicks = grid lines drawn by the time ruler (mirrors the
/// `buildTempoGridLines` Tempo Map branch, union of weak and strong lines):
/// - Weak clicks (`step_beats > 0`): `segment start + k×step×seconds-per-beat`, k = 0, 1, 2, ...
///   (the change point itself is a grid line); odd k gets the Swing offset (only for weak lines
///   that do not coincide with a bar line; mirrors `swingAt`; bar lines never shift).
/// - Strong clicks (bar lines): `segment start + k×beatsPerBar×seconds-per-beat`, all accented
///   and unaffected by Swing. Bar lines expand independently of the weak grid (e.g. 3.5 beats in
///   a 7/8 segment is off the 1/4 grid but the ruler draws it too), or strong beats would be lost.
/// - A weak line coinciding with an in-segment bar line is accented too (`k×step` is a multiple
///   of `beats_per_bar`); clicks on the same frame merge at the end (segment boundary = last line
///   of the previous segment + k=0 of the next).
pub fn build_click_schedule(
    segments: &[MetroSegment],
    step_beats: f64,
    sample_rate: u32,
    duration_sec: f64,
    swing_percent: f64,
) -> Vec<MetronomeClick> {
    let mut clicks: Vec<MetronomeClick> = Vec::new();
    if !duration_sec.is_finite() || duration_sec <= 0.0 || sample_rate == 0 {
        return clicks;
    }
    let sr = sample_rate as f64;
    let eps = 1e-9;
    let swing = swing_percent.clamp(0.0, 100.0) / 100.0;
    let bar_only = !(step_beats.is_finite() && step_beats > eps);
    let step = if bar_only { 0.0 } else { step_beats };
    // Defensive cap against unbounded memory / sort time for extreme grid × duration
    // combinations. On a hit, truncate and warn (the later segment is dropped whole).
    const MAX_SCHEDULE_CLICKS: usize = 2_000_000;
    let mut truncated = false;

    'segments: for seg in segments {
        let seg_len = seg.end_sec - seg.start_sec;
        if seg_len <= eps {
            continue;
        }
        let bpb = seg.beats_per_bar.max(1.0);
        // Weak grid lines (skipped in bar_only mode).
        if !bar_only {
            let line_sec = step * seg.sec_per_beat;
            let line_count = (seg_len / line_sec + eps).floor().max(0.0) as u64;
            for k in 0..=line_count {
                // Swing: odd cells of weak grid lines only (mirrors frontend swingAt: k % 2 == 1).
                // A weak line coinciding with an in-segment bar line does not shift: bar lines
                // never shift, or the same beat would double-click (shifted weak + unshifted bar).
                let r = (k as f64 * step) % bpb;
                let accent = r < 1e-4 || (bpb - r).abs() < 1e-4;
                let swing_sec = if k % 2 == 1 && !accent {
                    swing * 0.5 * step * seg.sec_per_beat
                } else {
                    0.0
                };
                let t = seg.start_sec + k as f64 * line_sec + swing_sec;
                if t > duration_sec + 1e-6 {
                    break;
                }
                let frame = (t * sr).round().max(0.0) as u64;
                clicks.push(MetronomeClick { frame, accent });
                if clicks.len() >= MAX_SCHEDULE_CLICKS {
                    truncated = true;
                    break 'segments;
                }
            }
        }
        // Strong grid lines (bar lines, all accented, never shifted).
        let bar_sec = bpb * seg.sec_per_beat;
        let bar_count = (seg_len / bar_sec + eps).floor().max(0.0) as u64;
        for k in 0..=bar_count {
            let t = seg.start_sec + k as f64 * bar_sec;
            if t > duration_sec + 1e-6 {
                break;
            }
            let frame = (t * sr).round().max(0.0) as u64;
            clicks.push(MetronomeClick {
                frame,
                accent: true,
            });
            if clicks.len() >= MAX_SCHEDULE_CLICKS {
                truncated = true;
                break 'segments;
            }
        }
    }
    if truncated {
        log::warn!("metronome click schedule truncated at {MAX_SCHEDULE_CLICKS} clicks");
    }

    // The segment boundary (next change point) is both the last line of the previous segment and
    // k=0 bar line of the next: merge on the same frame, accent is the union (a change point is
    // always a bar line, as in beatToBarBeat).
    clicks.sort_by_key(|c| c.frame);
    let mut merged: Vec<MetronomeClick> = Vec::with_capacity(clicks.len());
    for click in clicks {
        match merged.last_mut() {
            Some(last) if last.frame == click.frame => last.accent |= click.accent,
            _ => merged.push(click),
        }
    }
    merged
}

#[cfg(test)]
mod tests;
