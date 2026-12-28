//! Diagnostic readouts: block-level ring, buffer audit and click report.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/diagnostics.md
use super::*;
impl ExtensionOwner {
    /// Preallocates the block-level diagnostics ring (non-audio thread; idempotent).
    pub(crate) fn init_block_trace(&self) {
        let _ = self
            .block_trace
            .get_or_init(|| Box::new(BlockTraceRing::new()));
    }

    /// Records the per-block maximum declared by `setupProcessing` (diagnostics only).
    pub fn note_max_samples_per_block(&self, value: i32) {
        self.max_samples_per_block
            .store(value.max(0), Ordering::Release);
    }

    /// Records one output-fully-written audit (called by the vst3 layer at the high level).
    ///
    /// Answers "did any frame of this block never get written"; see the design notes.
    /// Atomics only on the audio thread; formatting is left to the actor.
    pub(crate) fn note_buffer_audit(
        &self,
        audit: crate::audio_block::BufferAudit,
        scrubbed: usize,
        aliased: usize,
        in_place: bool,
        frames: usize,
    ) {
        self.buffer_audit_channels
            .store(audit.channels as u32, Ordering::Relaxed);
        self.buffer_audit_frames
            .store(frames as u32, Ordering::Relaxed);
        self.buffer_audit_unwritten
            .fetch_max(audit.unwritten as u64, Ordering::Relaxed);
        self.buffer_audit_scrubbed
            .fetch_max(scrubbed as u64, Ordering::Relaxed);
        self.buffer_audit_aliased
            .fetch_max(aliased as u32, Ordering::Relaxed);
        self.buffer_audit_in_place
            .store(in_place, Ordering::Relaxed);
    }

    /// Formats the write-fully audit result as one line (non-realtime thread).
    pub(crate) fn log_buffer_audit(&self) {
        if !self.buffer_audit_active.swap(true, Ordering::AcqRel) {
            // First call only arms the flag: nothing to report yet.
            return;
        }
        let unwritten = self.buffer_audit_unwritten.load(Ordering::Acquire);
        // aliased / in_place stay in the log: on in-place hosts unwritten=0 + aliased=2 is
        // healthy, unwritten>0 is a real missed write. `scrubbed` (non-finite samples zeroed
        // on a missed write, see `render_block`) is emitted here, not logged on the audio thread.
        let line = format!(
            "[buf] audit: channels={} frames={} unwritten={unwritten} scrubbed={} aliased={} in_place={} output={}",
            self.buffer_audit_channels.load(Ordering::Acquire),
            self.buffer_audit_frames.load(Ordering::Acquire),
            self.buffer_audit_scrubbed.load(Ordering::Acquire),
            self.buffer_audit_aliased.load(Ordering::Acquire),
            self.buffer_audit_in_place.load(Ordering::Acquire),
            self.capture_output().as_str(),
        );
        let mut last = self.last_buffer_diag.lock_or_recover();
        if last.as_deref() != Some(line.as_str()) {
            *last = Some(line.clone());
            if unwritten > 0 {
                log::warn!("{line}");
            } else {
                log::info!("{line}");
            }
        }
    }

    /// Counts a block cleared by the gate (diagnostics). Counted per stream: prefetch/offline
    /// clears must be 0.
    ///
    /// `rolling` = the block's transport phase is `Rolling` (position really advancing). Such
    /// a block is audible, so a gate clear is a real silence break and is counted separately
    /// (see `gate_cleared_rolling`).
    pub(crate) fn note_gate_cleared(&self, stream: ProcessStream, rolling: bool) {
        self.gate_cleared.fetch_add(1, Ordering::Relaxed);
        if rolling {
            self.gate_cleared_rolling.fetch_add(1, Ordering::Relaxed);
        }
        self.stream_gate_cleared[stream.index()].fetch_add(1, Ordering::Relaxed);
    }

    /// ARA instance fell back to host audio because the snapshot was not ready (see the
    /// `Untouched` branch of `capture_stage`).
    pub(crate) fn note_bound_snapshot_fallback(&self, fell_back: bool) {
        if fell_back {
            self.bound_snapshot_fallback.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Records which output arbitration tier this block took (called by `capture_stage`
    /// after deciding). I-2 readout: a tier change between adjacent blocks may be an audible
    /// click. One integer compare and two atomic writes; the report is built off-thread
    /// (see `log_capture_report`).
    pub(crate) fn note_output_rung(&self, output: CaptureOutput) {
        if let Some(ring) = self.block_trace.get() {
            ring.update_last_rung(output.code());
        }
        let code = u32::from(output.code());
        let previous = self.rung_previous.swap(code, Ordering::AcqRel);
        // `0` encodes `Untouched` and is also the never-recorded initial value; a separate
        // valid bit tells them apart, else the first block counts as a switch (same lesson
        // as `primed` in `apply_output_declick`).
        if !self.rung_valid.swap(true, Ordering::AcqRel) {
            return;
        }
        if previous != code {
            self.rung_switches.fetch_add(1, Ordering::Relaxed);
            self.rung_last_from.store(previous, Ordering::Release);
            self.rung_last_to.store(code, Ordering::Release);
            // A new playback / take restarts the count; the non-realtime thread zeroes the
            // switch count from `pass_epoch` (no allocation or formatting on the audio thread).
            self.pass_switches.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Takes the pending "write a block-level trace" request (non-audio thread).
    pub(crate) fn take_trace_wanted(&self) -> bool {
        let wanted = self.trace_wanted.swap(false, Ordering::AcqRel);
        if wanted {
            self.trace_logged.store(true, Ordering::Release);
        }
        wanted
    }

    /// Audio thread: counts and writes one block-level record. Lock-free, no allocation.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn note_block_trace(
        &self,
        state: u32,
        mode: i32,
        stream: ProcessStream,
        raw_start: i64,
        position: i64,
        frames: usize,
        playing: bool,
        phase: TransportPhase,
        playing_rising: bool,
        cycle_wrap: bool,
        split: u8,
        had_previous: bool,
        allow_output: bool,
        capture: u8,
        capture_started: bool,
        time: StreamTime,
        rate: f64,
        counted: bool,
    ) {
        self.blocks_seen.fetch_add(1, Ordering::Relaxed);
        self.stream_blocks[stream.index()].fetch_add(1, Ordering::Relaxed);
        if playing {
            self.blocks_playing.fetch_add(1, Ordering::Relaxed);
            self.stream_playing_blocks[stream.index()].fetch_add(1, Ordering::Relaxed);
        }
        let flow = phase != TransportPhase::Resting;
        if flow && !playing {
            self.blocks_flow_without_playing
                .fetch_add(1, Ordering::Relaxed);
            self.stream_flow_without_playing[stream.index()].fetch_add(1, Ordering::Relaxed);
        }
        // Leave evidence only on Capture-related instances (no log spam for pure ARA ones).
        // One report per suspicious window: the actor sets `trace_logged` after the dump and
        // it resets only when the host returns to pinned/stopped.
        let suspicious = (!playing && flow) || raw_start < 0;
        if (self.capture.is_armed() || self.capture.has_material())
            && suspicious
            && !self.trace_logged.load(Ordering::Relaxed)
        {
            self.trace_wanted.store(true, Ordering::Release);
        }
        if !playing && !flow && (self.capture.is_armed() || self.capture.has_material()) {
            self.trace_logged.store(false, Ordering::Release);
        }
        if let Some(ring) = self.block_trace.get() {
            let source = self
                .streams
                .get(stream.index())
                .and_then(|geometry| {
                    PositionSource::from_code(geometry.last_source.load(Ordering::Relaxed))
                })
                .unwrap_or(PositionSource::Project);
            ring.write(
                state,
                mode,
                stream,
                raw_start,
                position,
                source,
                frames,
                playing,
                playing_rising,
                phase,
                cycle_wrap,
                split,
                had_previous,
                allow_output,
                capture,
                capture_started,
                time,
                rate,
                counted,
            );
        }
    }

    /// Block-level diagnostics as JSON (non-audio thread); `trace_limit` caps ring records.
    pub fn block_diagnostics_json(&self, trace_limit: usize) -> serde_json::Value {
        let capture = self.capture.capture_diagnostics().map(|capture| {
            serde_json::json!({
                "preroll_frames_dropped": capture.preroll_frames_dropped,
                "pending_stashed": capture.pending_stashed,
                "pending_committed": capture.pending_committed,
                "pending_discarded": capture.pending_discarded,
                "pending_ready": capture.pending_ready,
                "pending_available": capture.pending_available,
                "gaps": capture.gaps,
                "backwards": capture.backwards,
                "dropouts": capture.dropouts,
                "oversized_blocks": capture.oversized_blocks,
                "silent_blocks": capture.silent_blocks,
                "spares": capture.spared,
                "elected": capture.elected.map(|stream| stream.as_str()),
                "stream_switches": capture.stream_switches,
                "repeated_blocks": capture.repeated_blocks,
                "overlapped_frames": capture.overlapped_frames,
                "resting_blocks": capture.resting_blocks,
                "resting_frames": capture.resting_frames,
                "overwritten_blocks": capture.overwritten_blocks,
                "overwritten_frames": capture.overwritten_frames,
                "overhang_trimmed_frames": capture.overhang_trimmed_frames,
                "cycle_splits": capture.cycle_splits,
                "resync_bridged_frames": capture.resync_bridged_frames,
                // Times the whole start window was never written and resync made up a segment.
                // After T1 this should stay 0; > 0 means the stage/commit chain still leaks,
                // though T2 keeps the timeline unbroken.
                "bridged_window_blocks": capture.bridged_window_blocks,
                // Start lead silence: when capture starts after playback, it is synthesized
                // into the segment head.
                "pre_roll_frames": capture.pre_roll_frames,
                // T19: bypass queue. Staged under contention, written on the next lock;
                // `dropped > 0` means slots were full while contention persisted (holes).
                "bypass_pending": self.capture.bypass_pending(),
            })
        });
        let stream = |index: usize| {
            let locked_zero = self.streams[index]
                .alignment_locked_zero
                .load(Ordering::Acquire);
            let locked_zero = (locked_zero != NO_POSITION).then_some(locked_zero);
            serde_json::json!({
                "blocks": self.stream_blocks[index].load(Ordering::Acquire),
                "playing": self.stream_playing_blocks[index].load(Ordering::Acquire),
                "flow_without_playing": self.stream_flow_without_playing[index]
                    .load(Ordering::Acquire),
                "gate_cleared": self.stream_gate_cleared[index].load(Ordering::Acquire),
                "resting": self.stream_resting_blocks[index].load(Ordering::Acquire),
                "rolling": self.stream_rolling_blocks[index].load(Ordering::Acquire),
                // Position accounting: `counted` = blocks advanced by the counter; `jumps` =
                // host position differed from the counter; `rewinds` = backward blocks (0 in
                // steady state); `passes` = how many new playbacks this stream saw.
                "counted": self.streams[index]
                    .counted_blocks
                    .load(Ordering::Acquire),
                "counted_frames": self.streams[index]
                    .counted_frames
                    .load(Ordering::Acquire),
                "jumps": self.streams[index].jumps.load(Ordering::Acquire),
                "last_jump": self.streams[index].last_jump.load(Ordering::Acquire),
                "rewinds": self.streams[index].clock_rewinds.load(Ordering::Acquire),
                "passes": self.streams[index].pass.load(Ordering::Acquire),
                // Tape index alignment: availability, lookups, candidates, ambiguity, lock latency.
                "alignment_index_ready": self.streams[index]
                    .alignment_index_ready
                    .load(Ordering::Acquire),
                "alignment_lookup_blocks": self.streams[index]
                    .alignment_lookup_blocks
                    .load(Ordering::Acquire),
                "alignment_window_hits": self.streams[index]
                    .alignment_window_hits
                    .load(Ordering::Acquire),
                "alignment_candidate_blocks": self.streams[index]
                    .alignment_candidate_blocks
                    .load(Ordering::Acquire),
                "alignment_ambiguous_blocks": self.streams[index]
                    .alignment_ambiguous_blocks
                    .load(Ordering::Acquire),
                "alignment_max_candidates": self.streams[index]
                    .alignment_max_candidates
                    .load(Ordering::Acquire),
                "alignment_evidence_frames": self.streams[index]
                    .alignment_evidence_frames
                    .load(Ordering::Acquire),
                "alignment_locked_zero": locked_zero,
                "alignment_lock_latency_frames": self.streams[index]
                    .alignment_lock_latency_frames
                    .load(Ordering::Acquire),
                "alignment_contradictions": self.streams[index]
                    .alignment_contradictions
                    .load(Ordering::Acquire),
                // Above 0: the old rule would have anchored this stream at `hint`.
                "anchor_position_suppressed": self.streams[index]
                    .anchor_position_suppressed
                    .load(Ordering::Acquire),
            })
        };
        // Position accounting totals over the three streams.
        let (counted_blocks, jumps, passes) =
            self.streams
                .iter()
                .fold((0u64, 0u64, 0u64), |(counted, jumps, passes), geometry| {
                    (
                        counted.saturating_add(geometry.counted_blocks.load(Ordering::Acquire)),
                        jumps.saturating_add(geometry.jumps.load(Ordering::Acquire)),
                        passes.saturating_add(geometry.pass.load(Ordering::Acquire)),
                    )
                });
        serde_json::json!({
            "blocks_seen": self.blocks_seen.load(Ordering::Acquire),
            "blocks_playing": self.blocks_playing.load(Ordering::Acquire),
            "blocks_flow_without_playing": self.blocks_flow_without_playing.load(Ordering::Acquire),
            "gate_cleared": self.gate_cleared.load(Ordering::Acquire),
            "gate_cleared_rolling": self.gate_cleared_rolling.load(Ordering::Acquire),
            "bound_snapshot_fallback": self.bound_snapshot_fallback.load(Ordering::Acquire),
            "continuous_used": self.continuous_used.load(Ordering::Acquire),
            "music_used": self.music_used.load(Ordering::Acquire),
            "counted_blocks": counted_blocks,
            "jumps": jumps,
            "passes": passes,
            "position_resyncs": self.position_resyncs.load(Ordering::Acquire),
            "bound_fallback": {
                "snapshot_missing_blocks": self.bound_snapshot_fallback.load(Ordering::Acquire),
                "promoted_to_renderer": self
                    .promoted_to_renderer
                    .load(Ordering::Acquire),
                "rebind_count": self.rebind_generation.load(Ordering::Acquire),
                // Times the companion's one-shot binding was reset and rebuilt. 1 is normal
                // on project reopen; steady growth means the host keeps rebinding.
                "companion_resets": self.companion_reset_count(),
            },
            // Restore readouts: 0 = never tried, 1 = applied, 2 = waiting for document /
            // retrying, 3 = failed.
            "restore": {
                "status": self.restore_status.load(Ordering::Acquire),
                "error": self.restore_error.lock_or_recover().clone(),
                "applied_generation": self
                    .restore_applied_generation
                    .load(Ordering::Relaxed),
            },
            "clock": {
                "counted_blocks": counted_blocks,
                "jumps": jumps,
                "passes": passes,
            },
            "cycle_wraps": self.cycle_wraps.load(Ordering::Acquire),
            "cycle_wrap_unknown": self.cycle_wrap_unknown.load(Ordering::Acquire),
            "cycle_splits": self.cycle_splits.load(Ordering::Acquire),
            "streams": {
                "realtime": stream(ProcessStream::Realtime.index()),
                "prefetch": stream(ProcessStream::Prefetch.index()),
                "offline": stream(ProcessStream::Offline.index()),
            },
            "repeats_suppressed": self.repeats_suppressed.load(Ordering::Acquire),
        // T3: read-cursor correction; the jump size is the most direct measure of the
        // click 0.4-0.7 s after playback start.
        "position_corrections": self.position_corrections.load(Ordering::Acquire),
        "max_correction_frames": self.max_correction_frames.load(Ordering::Acquire),
            "max_samples_per_block": self.max_samples_per_block.load(Ordering::Acquire),
            "capture": capture,
            "trace": self
                .block_trace
                .get()
                .map(|ring| ring.snapshot(trace_limit))
                .unwrap_or_default(),
        })
    }
}
