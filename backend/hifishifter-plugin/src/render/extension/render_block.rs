//! Output arbitration: the single implementation from "what should this block play" to
//! "write samples into the host planes".
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/render_block.md

use super::*;

/// Result of rendering one block. Not a `bool`: "no output" and "unusable host data" differ.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderOutcome {
    /// The block was handled (filled, cleared or passed through).
    Done,
    /// No usable audio this block (offline snapshot not ready, or no project position).
    NotReady,
    /// Host data unusable (invalid arguments).
    Invalid,
    /// Unsupported shape (e.g. partially overlapping input/output planes).
    Unsupported,
}

impl ExtensionOwner {
    /// Writes this block into the host output. Lock-free, allocation-free; audio-thread safe.
    ///
    /// The call order is part of the contract:
    ///
    /// 1. editor-only role: pass through;
    /// 2. host item muted: fade out (a hard clear is a step at the block start);
    /// 3. no project position: clear;
    /// 4. gate says silent: fade out;
    /// 5. unknown process mode: pass through;
    /// 6. capture stage: it either writes the output itself (`Handled`) or names the
    ///    publisher to read and whether to pass the host signal through outside the range;
    /// 7. never clear before a layered copy;
    /// 8. seam declick runs last, after the write.
    ///
    /// # Safety
    /// `block` planes come from the host; non-null planes hold at least `frames` frames.
    /// They are used only within this callback and no pointer is retained.
    pub unsafe fn render_block(
        &self,
        block: &mut crate::audio_block::AudioBlock<'_>,
        context: Option<crate::block_context::BlockContext>,
        evidence: Option<BlockEvidence>,
    ) -> RenderOutcome {
        // Write-full audit: pre-fill NaN, rescan before returning. It wraps the arbitration
        // fn because it must cover every return path (see the docs page).
        let auditing = crate::audio_stats::buffer_audit_enabled();
        // Never pre-fill aliased (in-place) planes: that would corrupt the host input.
        // The returned count of skipped planes is reported separately in the audit.
        let aliased = if auditing { block.poison_outputs() } else { 0 };
        // SAFETY: guaranteed by this function's caller contract (see `render_block_inner`).
        let outcome = unsafe { self.render_block_inner(block, context, evidence) };
        if auditing {
            let audit = block.count_unwritten();
            // Scrub non-finite samples so the host never receives NaN. Counts are logged by
            // a non-realtime thread (`log_buffer_audit`); the audio thread must not take the
            // log lock or do file I/O.
            let scrubbed = if audit.unwritten > 0 {
                block.sanitize_non_finite_outputs()
            } else {
                0
            };
            self.note_buffer_audit(audit, scrubbed, aliased, block.in_place, block.frames);
        }
        outcome
    }

    /// Output arbitration proper; the write-full audit wraps it in [`Self::render_block`].
    ///
    /// # Safety
    /// Same as [`Self::render_block`].
    unsafe fn render_block_inner(
        &self,
        block: &mut crate::audio_block::AudioBlock<'_>,
        context: Option<crate::block_context::BlockContext>,
        evidence: Option<BlockEvidence>,
    ) -> RenderOutcome {
        if self.is_editor_only() {
            // Editor-only role is not a playback renderer: keep the host's fade/gain/FX,
            // including stopped-transport monitoring.
            return match unsafe { block.pass_through() } {
                Ok(()) => RenderOutcome::Done,
                Err(crate::audio_abi::BufferError::InvalidArgument) => RenderOutcome::Invalid,
                Err(crate::audio_abi::BufferError::UnsupportedFormat) => RenderOutcome::Unsupported,
            };
        }
        if self.host_item_muted() {
            // Host mute is a source switch; a hard clear steps at the block start. Use the
            // gate declick path: fade from the previous tail to zero, then zeros. That fn
            // fills the whole block, so do NOT call `clear_output` as well.
            let Some(stream) = ProcessStream::from_mode(block.mode) else {
                // Unknown process_mode: must not pose as realtime and touch capture/declick state.
                block.clear_output();
                return RenderOutcome::Done;
            };
            self.apply_gate_fade_out(stream, &mut block.output, block.frames);
            return RenderOutcome::Done;
        }
        let Some(context) = context else {
            // No project position: nothing to select, output silence.
            self.snapshots[0].misses.fetch_add(1, Ordering::Relaxed);
            block.clear_output();
            return if block.is_offline() {
                RenderOutcome::NotReady
            } else {
                RenderOutcome::Done
            };
        };
        // Unknown process_mode: pass through (treating it as Realtime would pollute realtime
        // capture/gate state). This check must stay BEFORE the stopped-transport gate below,
        // which defaults the stream to Realtime and clears gate/declick state.
        if ProcessStream::from_mode(block.mode).is_none() {
            let _ = unsafe { block.pass_through() };
            return RenderOutcome::Done;
        }
        // REAPER also processes a fixed cursor position while stopped; only offline export
        // may feed audio without kPlaying. This gate must run BEFORE `capture_stage`:
        // once a snapshot is written, clearing the output no longer removes it.
        if !block.is_offline() && !self.capture_should_emit(evidence, context.playing) {
            let stream = evidence.map_or(ProcessStream::Realtime, |evidence| evidence.stream);
            // Report the phase too: "gate closed while rolling" is a bug, a stopped fade is not.
            self.note_gate_cleared(
                stream,
                evidence.is_some_and(|evidence| evidence.phase == TransportPhase::Rolling),
            );
            self.apply_gate_fade_out(stream, &mut block.output, block.frames);
            return RenderOutcome::Done;
        }
        // Capture stage: either writes the output itself (`Handled`) or says which publisher
        // to read and whether to pass the host signal outside the range (`Snapshot`).
        // Before any recording it passes through, so the plugin is transparent.
        let (snapshot_source, layered) = match unsafe { self.capture_stage(block, evidence) } {
            CaptureStage::Handled => return RenderOutcome::Done,
            CaptureStage::Snapshot { source, layered } => (source, layered),
        };
        // Never clear before a layered copy: it reads the input, which is this very buffer
        // on in-place hosts.
        if !layered {
            block.clear_output();
        }
        // Pick the snapshot by the `setupProcessing` rate: non-native rates use the nearest
        // declared native snapshot, resampled linearly by `copy_block`. The raw tape is a
        // single copy (project rate at capture), so it is not rate-selected.
        let publisher = match snapshot_source {
            SnapshotSource::Processed => {
                &self.snapshots[self.snapshot_index_for_rate(context.sample_rate)]
            }
            SnapshotSource::Raw => &self.raw_tape,
        };
        // Output rate is the processContext rate; if missing/invalid fall back to the
        // `setupProcessing` rate (a 0 would trigger a huge pointless resample).
        let output_rate = if context.sample_rate.is_finite() && context.sample_rate > 0.0 {
            context.sample_rate
        } else {
            self.setup_sample_rate()
        };
        // B0: layered-copy coverage reading; the loop-split parts are merged here.
        let mut layered_probe = crate::render::snapshot::LayeredProbe::default();
        // Re-take the input view before writing (needed for the layered "outside range"
        // case). No allocation: `planes` only borrows the host buffer.
        let input = unsafe { block.input.planes(block.frames) };
        let ready = unsafe {
            if layered {
                match evidence {
                    Some(evidence) => {
                        let mut ready = true;
                        for part in evidence.split.iter() {
                            let mut part_probe = crate::render::snapshot::LayeredProbe::default();
                            ready &= publisher.copy_block_layered_at_probed(
                                part.position,
                                output_rate.max(1.0) as u32,
                                &mut block.output,
                                part.input_offset,
                                part.frames,
                                &input,
                                part.input_offset,
                                &mut part_probe,
                            );
                            layered_probe.merge(part_probe);
                        }
                        ready
                    }
                    None => publisher.copy_block_layered_at_probed(
                        context.project_time_samples,
                        output_rate.max(1.0) as u32,
                        &mut block.output,
                        0,
                        block.frames,
                        &input,
                        0,
                        &mut layered_probe,
                    ),
                }
            } else {
                match evidence {
                    Some(evidence) => {
                        let mut ready = true;
                        for part in evidence.split.iter() {
                            ready &= publisher.copy_block_at(
                                part.position,
                                output_rate.max(1.0) as u32,
                                &mut block.output,
                                part.input_offset,
                                part.frames,
                            );
                        }
                        ready
                    }
                    None => publisher.copy_block(
                        context.project_time_samples,
                        output_rate.max(1.0) as u32,
                        &mut block.output,
                        block.frames,
                    ),
                }
            }
        };
        // Declick runs after the snapshot write: it crossfades the previous block's tail with
        // the new signal.
        let declick_stream = evidence.map_or(ProcessStream::Realtime, |evidence| evidence.stream);
        if layered {
            self.note_layered_probe(declick_stream, layered_probe);
        }
        // No whole-block host passthrough on read-cursor jumps: one declick crossfade at the
        // seam is enough (see the docs page).
        self.apply_output_declick(declick_stream, &mut block.output, block.frames);
        // MIDI preview only enters non-Offline streams (Prefetch output is played later);
        // Offline is the final render and must never contain the reference tone.
        if !block.is_offline() {
            let schedule = self.midi_preview.load();
            if !schedule.is_empty() {
                let left = block.output.pointer(0);
                let right = block.output.pointer(1);
                let pos0 = context.project_time_samples.max(0) as u64;
                hifishifter_kernel::midi_preview::mix_into_planar(
                    [left, right],
                    block.frames,
                    &schedule,
                    pos0,
                    pos0.saturating_add(block.frames as u64),
                    output_rate.max(1.0) as u32,
                );
                block.output.set_silence_flags(0);
            }
        }
        if block.is_offline() && !ready {
            return RenderOutcome::NotReady;
        }
        // In-place: flatten the silence mask (see `AudioBlock::in_place`). It is only a hint,
        // so "not silent" is always safe.
        if block.in_place {
            block.output.set_silence_flags(0);
        }
        RenderOutcome::Done
    }
}

impl ExtensionOwner {
    /// Full semantics of one `process`: capture observation, then output arbitration.
    /// `precision` is the host sample width (0 = 32-bit float); `context` is `None` when
    /// the host gave no time facts.
    ///
    /// # Safety
    /// `block` planes come from the host; non-null planes hold at least `frames` frames.
    /// They are used only within this callback and no pointer is retained.
    pub unsafe fn process_audio(
        &self,
        block: &mut crate::audio_block::AudioBlock<'_>,
        context: Option<crate::block_context::BlockContext>,
        precision: i32,
    ) -> RenderOutcome {
        self.begin_process_block(precision);
        // Offline first block waits once for a snapshot (see `await_offline_first_block`),
        // otherwise the first block is silent and gets baked into the export.
        if block.is_offline() {
            self.await_offline_first_block();
        }
        // The process stream is read from the block (`AudioBlock::mode`), the single source.
        // Unknown modes are unobservable, like a missing context.
        let stream = ProcessStream::from_mode(block.mode);
        let evidence = match (context, stream) {
            (Some(context), Some(stream)) => {
                // SAFETY: caller guarantees non-null input planes have `frames` readable
                // frames and the slices do not outlive this callback.
                let planes = unsafe { block.input.planes(block.frames) };
                let input = hifishifter_capture::recorder::InputBlock {
                    start: context.project_time_samples,
                    frames: block.frames,
                    sample_rate: context.sample_rate,
                    planes,
                    playing: context.playing,
                };
                self.observe_input_block(input, context, stream)
            }
            // Without time facts skip observation entirely: lighting `sawContext` would
            // enable the record button on a host that cannot record.
            _ => None,
        };
        // No output: stop here. Observation needs only input and position, arbitration needs
        // writable planes; matches the VST3 `num_samples == 0 || num_outputs == 0` early exit.
        if block.frames == 0 || block.output.num_channels == 0 {
            return RenderOutcome::Done;
        }
        // SAFETY: same host buffer, used only within this callback.
        unsafe { self.render_block(block, context, evidence) }
    }

    /// Start of a block: periodic work plus sample-precision bookkeeping. Must run before
    /// any shape check. `precision`: 0 = 32-bit float, non-zero = unsupported width.
    pub fn begin_process_block(&self, precision: i32) {
        self.request_settle_if_overdue();
        self.capture().note_precision(precision);
    }

    /// Observation of a block: offline pass bookkeeping, capture observation, host clock
    /// sampling, in that fixed order (each step depends on the previous one).
    pub fn observe_input_block(
        &self,
        mut input: hifishifter_capture::recorder::InputBlock<'_>,
        context: crate::block_context::BlockContext,
        stream: ProcessStream,
    ) -> Option<BlockEvidence> {
        let effective_position = self.note_offline_block(
            context.project_time_samples,
            context.sample_rate,
            stream.index() as i32,
            input.frames,
        );
        if let Some(position) = effective_position {
            input.start = position;
        }
        let evidence = self.capture_observe_block(input, stream, context, effective_position);
        self.observe_transport(
            &context,
            stream.index() as i32,
            input.frames,
            evidence.is_some_and(|evidence| evidence.position_trusted),
            evidence
                .as_ref()
                .map_or(0, |evidence| evidence.playhead_offset),
        );
        evidence
    }
}
