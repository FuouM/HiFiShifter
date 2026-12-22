//! Per-block diagnostic ring: seqlock snapshots of the most recent blocks.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/trace.md
use super::*;
/// Capacity of the block diagnostic ring: 256 blocks is about 2.7 s of history at
/// 48 kHz / 512 frames.
pub(super) const BLOCK_TRACE_CAPACITY: usize = 256;

/// One block record. All fields are atomics; readers validate with the seqlock.
#[derive(Default)]
pub(super) struct BlockTraceRecord {
    pub(super) seq: AtomicU64,
    pub(super) state: AtomicU32,
    pub(super) mode: AtomicI32,
    pub(super) stream: AtomicU8,
    pub(super) start: AtomicI64,
    pub(super) position: AtomicI64,
    pub(super) position_source: AtomicU8,
    pub(super) frames: AtomicU32,
    pub(super) playing: AtomicBool,
    pub(super) playing_rising: AtomicBool,
    pub(super) phase: AtomicU8,
    pub(super) flow: AtomicBool,
    pub(super) cycle_wrap: AtomicBool,
    pub(super) split: AtomicU8,
    pub(super) had_previous: AtomicBool,
    pub(super) emitted: AtomicBool,
    pub(super) capture: AtomicU8,
    pub(super) capture_started: AtomicBool,
    pub(super) rung: AtomicU8,
    // -- Host time fields (`[capture] ctx` answers "what did the host actually give") --
    pub(super) continuous: AtomicI64,
    pub(super) continuous_valid: AtomicBool,
    pub(super) music_bits: AtomicU64,
    pub(super) music_valid: AtomicBool,
    /// Tempo is recorded because the Music branch needs `music` and `tempo` both valid.
    pub(super) tempo_bits: AtomicU64,
    pub(super) tempo_valid: AtomicBool,
    /// `0` = no loop; `1` = loop with complete metadata; `2` = loop with incomplete metadata.
    pub(super) cycle: AtomicU8,
    pub(super) rate_bits: AtomicU64,
    /// Whether this block's position was advanced by the **counter** (see `StreamBlock::counted`).
    pub(super) counted: AtomicBool,
}

/// Preallocated block ring (SPSC: audio thread writes, actor/diagnostics read).
pub(super) struct BlockTraceRing {
    pub(super) head: AtomicU64,
    pub(super) records: Vec<BlockTraceRecord>,
}

impl BlockTraceRing {
    pub(super) fn new() -> Self {
        Self {
            head: AtomicU64::new(0),
            records: (0..BLOCK_TRACE_CAPACITY)
                .map(|_| BlockTraceRecord::default())
                .collect(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn write(
        &self,
        state: u32,
        mode: i32,
        stream: ProcessStream,
        raw_start: i64,
        position: i64,
        position_source: PositionSource,
        frames: usize,
        playing: bool,
        playing_rising: bool,
        phase: TransportPhase,
        cycle_wrap: bool,
        split: u8,
        had_previous: bool,
        emitted: bool,
        capture: u8,
        capture_started: bool,
        time: StreamTime,
        rate: f64,
        counted: bool,
    ) {
        let index = self.head.fetch_add(1, Ordering::Relaxed) as usize % self.records.len();
        let record = &self.records[index];
        record.seq.fetch_add(1, Ordering::Relaxed);
        record.state.store(state, Ordering::Relaxed);
        record.mode.store(mode, Ordering::Relaxed);
        record.stream.store(stream.code(), Ordering::Relaxed);
        record.start.store(raw_start, Ordering::Relaxed);
        record.position.store(position, Ordering::Relaxed);
        record
            .position_source
            .store(position_source.code(), Ordering::Relaxed);
        record
            .frames
            .store(u32::try_from(frames).unwrap_or(u32::MAX), Ordering::Relaxed);
        record.playing.store(playing, Ordering::Relaxed);
        record
            .playing_rising
            .store(playing_rising, Ordering::Relaxed);
        record.phase.store(phase.code(), Ordering::Relaxed);
        record
            .flow
            .store(phase != TransportPhase::Resting, Ordering::Relaxed);
        record.cycle_wrap.store(cycle_wrap, Ordering::Relaxed);
        record.split.store(split, Ordering::Relaxed);
        record.had_previous.store(had_previous, Ordering::Relaxed);
        record.emitted.store(emitted, Ordering::Relaxed);
        record.capture.store(capture, Ordering::Relaxed);
        record
            .capture_started
            .store(capture_started, Ordering::Relaxed);
        record.rung.store(0, Ordering::Relaxed);
        record
            .continuous
            .store(time.continuous.unwrap_or(i64::MIN), Ordering::Relaxed);
        record
            .continuous_valid
            .store(time.continuous.is_some(), Ordering::Relaxed);
        record
            .music_bits
            .store(time.music.unwrap_or(f64::NAN).to_bits(), Ordering::Relaxed);
        record
            .music_valid
            .store(time.music.is_some(), Ordering::Relaxed);
        record
            .tempo_bits
            .store(time.tempo.unwrap_or(f64::NAN).to_bits(), Ordering::Relaxed);
        record
            .tempo_valid
            .store(time.tempo.is_some(), Ordering::Relaxed);
        record.cycle.store(
            if time.cycle_active {
                1 + u8::from(!time.cycle_valid)
            } else {
                0
            },
            Ordering::Relaxed,
        );
        record.rate_bits.store(rate.to_bits(), Ordering::Relaxed);
        record.counted.store(counted, Ordering::Relaxed);
        record.seq.fetch_add(1, Ordering::Release);
    }

    pub(super) fn update_last_rung(&self, rung: u8) {
        let head = self.head.load(Ordering::Relaxed);
        if head == 0 {
            return;
        }
        let index = (head - 1) as usize % self.records.len();
        let record = &self.records[index];
        record.seq.fetch_add(1, Ordering::Relaxed);
        record.rung.store(rung, Ordering::Relaxed);
        record.seq.fetch_add(1, Ordering::Release);
    }

    /// Latest host context formatted as one `[capture] ctx: ...` line (tests only;
    /// production needs the shape key from `last_context`).
    #[cfg(test)]
    pub(super) fn last_context_line(&self) -> Option<String> {
        self.last_context().map(|(line, _)| line)
    }

    /// Latest block context plus a **shape key that excludes the position**, so the log
    /// line can be deduplicated by shape.
    pub(super) fn last_context(&self) -> Option<(String, String)> {
        let head = self.head.load(Ordering::Acquire);
        if head == 0 {
            return None;
        }
        let index = (head - 1) as usize % self.records.len();
        let record = &self.records[index];
        // seqlock: a read is stable only if both reads agree (the audio thread may be
        // writing the same slot).
        let first = record.seq.load(Ordering::Acquire);
        if !first.is_multiple_of(2) {
            return None;
        }
        let read = || {
            (
                record.state.load(Ordering::Relaxed),
                record.mode.load(Ordering::Relaxed),
                record.stream.load(Ordering::Relaxed),
                record.start.load(Ordering::Relaxed),
                record.position.load(Ordering::Relaxed),
                record.frames.load(Ordering::Relaxed),
                record.phase.load(Ordering::Relaxed),
                record.playing.load(Ordering::Relaxed),
                record.playing_rising.load(Ordering::Relaxed),
                record.cycle_wrap.load(Ordering::Relaxed),
                record.had_previous.load(Ordering::Relaxed),
                record.continuous.load(Ordering::Relaxed),
                record.continuous_valid.load(Ordering::Relaxed),
                record.music_bits.load(Ordering::Relaxed),
                record.music_valid.load(Ordering::Relaxed),
                record.tempo_bits.load(Ordering::Relaxed),
                record.tempo_valid.load(Ordering::Relaxed),
                record.cycle.load(Ordering::Relaxed),
                record.rate_bits.load(Ordering::Relaxed),
                record.counted.load(Ordering::Relaxed),
                record.emitted.load(Ordering::Relaxed),
                record.capture.load(Ordering::Relaxed),
                record.position_source.load(Ordering::Relaxed),
            )
        };
        let values = read();
        if record.seq.load(Ordering::Acquire) != first {
            return None;
        }
        let (
            state,
            mode,
            stream,
            raw_start,
            position,
            frames,
            phase,
            playing,
            playing_rising,
            cycle_wrap,
            had_previous,
            continuous,
            continuous_valid,
            music_bits,
            music_valid,
            tempo_bits,
            tempo_valid,
            cycle,
            rate_bits,
            counted,
            emitted,
            capture,
            position_source,
        ) = values;
        let rate = f64::from_bits(rate_bits);
        let music = f64::from_bits(music_bits);
        let tempo = f64::from_bits(tempo_bits);
        // `src=` is the position source actually used by this block, so an absurd `music`
        // value reads as "ignored" rather than "suspicious".
        let source = PositionSource::from_code(position_source).map_or("?", |value| value.as_str());
        // Shape key: everything except the position (see `last_context`).
        let key = format!(
            "stream={} mode={mode} state=0x{state:x} frames={frames} phase={phase} \
             playing={} rising={} cycle={} had_prev={} cycle_meta={} cont={}{} \
             music={}{} tempo={}{} rate={rate:.0} counted={} allow_output={} outcome={} src={source}",
            ProcessStream::from_code(stream).map_or("?", |value| value.as_str()),
            u8::from(playing),
            u8::from(playing_rising),
            cycle_wrap,
            u8::from(had_previous),
            cycle,
            if continuous_valid { continuous } else { 0 },
            if continuous_valid {
                "(valid)"
            } else {
                "(absent)"
            },
            if music_valid { music } else { 0.0 },
            if music_valid { "(valid)" } else { "(absent)" },
            if tempo_valid { tempo } else { 0.0 },
            if tempo_valid { "(valid)" } else { "(absent)" },
            u8::from(counted),
            u8::from(emitted),
            capture,
        );
        let line = format!(
            "[capture] ctx: stream={} mode={mode} state=0x{state:x} \
             raw={raw_start} pos={position} delta={} frames={frames} phase={phase} \
             playing={} rising={} cycle={} had_prev={} \
             cycle_meta={} cont={}{} music={}{} tempo={}{} rate={rate:.0} counted={} allow_output={} \
             outcome={} src={source}",
            ProcessStream::from_code(stream).map_or("?", |value| value.as_str()),
            position.saturating_sub(raw_start),
            u8::from(playing),
            u8::from(playing_rising),
            cycle_wrap,
            u8::from(had_previous),
            cycle,
            if continuous_valid { continuous } else { 0 },
            if continuous_valid {
                "(valid)"
            } else {
                "(absent)"
            },
            if music_valid { music } else { 0.0 },
            if music_valid { "(valid)" } else { "(absent)" },
            if tempo_valid { tempo } else { 0.0 },
            if tempo_valid { "(valid)" } else { "(absent)" },
            u8::from(counted),
            u8::from(emitted),
            capture,
        );
        Some((line, key))
    }

    /// The latest `limit` records in write order; torn records are skipped.
    pub(super) fn snapshot(&self, limit: usize) -> Vec<serde_json::Value> {
        let head = self.head.load(Ordering::Acquire);
        let count = usize::try_from(head)
            .unwrap_or(usize::MAX)
            .min(self.records.len())
            .min(limit);
        let mut out = Vec::with_capacity(count);
        for offset in 0..count {
            let index = (head.saturating_sub(1 + offset as u64)) as usize % self.records.len();
            let record = &self.records[index];
            let first = record.seq.load(Ordering::Acquire);
            if first & 1 != 0 {
                continue;
            }
            let state = record.state.load(Ordering::Relaxed);
            let mode = record.mode.load(Ordering::Relaxed);
            let stream = record.stream.load(Ordering::Relaxed);
            let start = record.start.load(Ordering::Relaxed);
            let position = record.position.load(Ordering::Relaxed);
            let position_source = record.position_source.load(Ordering::Relaxed);
            let frames = record.frames.load(Ordering::Relaxed);
            let playing = record.playing.load(Ordering::Relaxed);
            let playing_rising = record.playing_rising.load(Ordering::Relaxed);
            let phase = record.phase.load(Ordering::Relaxed);
            let flow = record.flow.load(Ordering::Relaxed);
            let cycle_wrap = record.cycle_wrap.load(Ordering::Relaxed);
            let split = record.split.load(Ordering::Relaxed);
            let had_previous = record.had_previous.load(Ordering::Relaxed);
            let emitted = record.emitted.load(Ordering::Relaxed);
            let capture = record.capture.load(Ordering::Relaxed);
            let capture_started = record.capture_started.load(Ordering::Relaxed);
            let rung = record.rung.load(Ordering::Relaxed);
            if record.seq.load(Ordering::Acquire) != first {
                continue;
            }
            out.push(serde_json::json!({
                "seq": first / 2,
                "state": state,
                "mode": mode,
                "stream": stream,
                "start": start,
                "position": position,
                "position_source": position_source,
                "frames": frames,
                "playing": playing,
                "playing_rising": playing_rising,
                "phase": phase,
                "flow": flow,
                "cycle_wrap": cycle_wrap,
                "split": split,
                "had_previous": had_previous,
                "emitted": emitted,
                "capture": capture,
                "capture_started": capture_started,
                "rung": rung,
            }));
        }
        out.reverse();
        out
    }
}
