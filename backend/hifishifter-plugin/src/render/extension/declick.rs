//! Output seam classification and declick (`apply_output_declick` / `apply_gate_fade_out`).
//!
//! Design notes: docs/backend/hifishifter-plugin/render/extension/declick.md
use super::*;
impl ExtensionOwner {
    /// Records this block's output source and declicks the seam.
    ///
    /// Called after the output is written; no allocation or locking (audio thread).
    ///
    /// # Safety
    /// `output` must be a valid VST3 output bus for this callback; `frames` must not exceed
    /// its plane length.
    /// Whether a source switch should fade in instead of crossfading. The test looks at both
    /// sides (different sources fade in); see the design notes.
    pub(super) fn seam(previous_kind: u8, kind: u8) -> Seam {
        match (Self::family(previous_kind), Self::family(kind)) {
            // Both sides are host passthrough: same signal, a short crossfade is enough.
            (ContentFamily::Passthrough, ContentFamily::Passthrough) => Seam::Crossfade,
            // One side is passthrough => different sources; overlaying would sound doubled.
            (ContentFamily::Passthrough, _) | (_, ContentFamily::Passthrough) => Seam::FadeIn,
            // Raw and Processed are two treatments of the same material: use the 20 ms
            // equal-power crossfade, not the 1.3 ms fade-in.
            (ContentFamily::Raw, ContentFamily::Processed)
            | (ContentFamily::Processed, ContentFamily::Raw) => Seam::WideCrossfade,
            // Same family and source, only the version changed: short crossfade.
            _ => Seam::Crossfade,
        }
    }

    /// Content family of an output source: the seam test only asks what kind of content
    /// each side carries, not which of the seven `CaptureOutput` values it is.
    pub(super) fn family(kind: u8) -> ContentFamily {
        if kind == CaptureOutput::Raw.code() {
            ContentFamily::Raw
        } else if kind == CaptureOutput::PendingSynthesis.code()
            || kind == CaptureOutput::PassThrough.code()
            // Recording monitor also emits host passthrough (input bus written as-is); a
            // fade-in would cut its first 5 ms.
            || kind == CaptureOutput::Recording.code()
        {
            ContentFamily::Passthrough
        } else {
            ContentFamily::Processed
        }
    }

    /// Arms one fade for a seam kind: captures the old signal, sets the width, resets progress.
    /// The width is stored in state so every block of a multi-block fade reads the same value.
    pub(super) fn arm_seam(&self, state: &OutputDeclickState, seam: Seam) {
        let len = match seam {
            Seam::FadeIn | Seam::Crossfade => OUTPUT_DECLICK_FRAMES,
            Seam::WideCrossfade => OUTPUT_WIDE_CROSSFADE_FRAMES,
            Seam::FirstBlock => OUTPUT_FIRST_BLOCK_FADE_FRAMES,
        };
        // Fade-in masks the old signal to 0; a crossfade keeps it.
        let keep = match seam {
            Seam::FadeIn | Seam::FirstBlock => 0,
            _ => u32::MAX,
        };
        // Equal power only for two unrelated sources (see `Seam::uses_equal_power`):
        // linear dips 6 dB at the midpoint; for two renders of the same content equal
        // power bumps +3 dB, so Crossfade stays linear.
        state
            .fade_curve
            .store(u32::from(seam.uses_equal_power()), Ordering::Release);
        // The old signal is the last `len` frames of the previous output, at the history end.
        let base = DECLICK_HISTORY_FRAMES - len;
        for channel in 0..2 {
            for index in 0..len {
                let old = state.tail[channel][base + index].load(Ordering::Relaxed);
                state.fade_from[channel][index].store(old & keep, Ordering::Relaxed);
            }
        }
        state.fade_len.store(len as u32, Ordering::Release);
        state.fade_pos.store(0, Ordering::Release);
        state.fade_active.store(true, Ordering::Release);
    }

    pub(crate) unsafe fn apply_output_declick(
        &self,
        stream: ProcessStream,
        output: &mut crate::audio_block::OutputBus<'_>,
        frames: usize,
    ) {
        if frames == 0 || output.num_channels == 0 {
            return;
        }
        let token = self.output_token[stream.index()].load(Ordering::Acquire);
        let Some(state) = self.declick.get(stream.index()) else {
            return;
        };
        // First block is judged by kind: a kind change (Raw <-> Processed, Processed ->
        // PendingSynthesis) is the audible seam; same-kind version updates go through the
        // `last_token` branch below. A first-block kind differing from the stream's last known
        // kind means the previous playback stopped on another source.
        let kind = (token & 0xFF) as u32;
        // `None` = stream never output a block (true first block); `Some(prev)` = previous kind.
        // Keep the two-line form: `bool::then` skips the closure when false, so `primed_kind`
        // would never be written on the first block and the next block would read 0
        // (`Untouched`) as the previous kind, mistaking a real switch for the same family.
        let was_primed = state.primed.swap(true, Ordering::AcqRel);
        let previous_kind = state.primed_kind.swap(kind, Ordering::AcqRel);
        let first_kind = was_primed.then_some(previous_kind);
        // B0: which seam kind this block armed (`None` = no source switch); the ledger uses
        // it to tell source-switch clicks from coverage-boundary clicks.
        let mut armed = crate::render::click::SeamCode::None;
        if first_kind.is_none() {
            // True first block: there is no previous tail. Passthrough stays as-is (it is
            // already continuous), but computed content (Raw / Processed) starts at an
            // arbitrary phase, so it fades in. Scoped to the Capture path only: on the ARA
            // path the host schedules regions and item fades, and an extra fade-in would
            // alter the host's own envelope.
            let capture_content = !self.is_bound() && self.capture.has_material();
            if capture_content && Self::family(kind as u8) != ContentFamily::Passthrough {
                self.arm_seam(state, Seam::FirstBlock);
                armed = crate::render::click::SeamCode::FadeIn;
            }
            state.last_token.store(token, Ordering::Release);
        } else if first_kind != Some(kind) {
            // Never declicked this round but the last round stopped on another source: still
            // declick; crossfade vs fade-in depends on whether the old source was passthrough.
            let previous_kind = first_kind.unwrap_or(kind) as u8;
            let seam = Self::seam(previous_kind, kind as u8);
            self.arm_seam(state, seam);
            armed = seam.code();
            state.last_token.store(token, Ordering::Release);
        } else if self.force_declick[stream.index()].swap(false, Ordering::AcqRel) {
            // T-A1-1: read-position jump inside one source. The token is unchanged but audio
            // slipped at the block edge (start window close, loop wrap, stream handoff); the
            // tail holds the samples actually output, so an equal-power crossfade is enough.
            let previous_token = state.last_token.load(Ordering::Acquire);
            let previous_kind = (previous_token & 0xFF) as u8;
            let seam = Self::seam(previous_kind, kind as u8);
            self.arm_seam(state, seam);
            armed = seam.code();
            state.last_token.store(token, Ordering::Release);
        } else {
            // Read the old value before the swap: the crossfade decision depends on it.
            let previous_token = state.last_token.load(Ordering::Acquire);
            if state.last_token.swap(token, Ordering::AcqRel) == token {
                // Same snapshot and version: no switch, no fade.
            } else {
                // Passthrough -> processed does not crossfade: `PendingSynthesis` /
                // `PassThrough` emit host audio, `Processed` emits vocoder output, so a
                // crossfade would sound like two voices. Fade the result in instead.
                let previous_kind = (previous_token & 0xFF) as u8;
                let current_kind = (token & 0xFF) as u8;
                let seam = Self::seam(previous_kind, current_kind);
                self.arm_seam(state, seam);
                armed = seam.code();
            }
        }
        let channels = output.channels();
        if state.fade_active.load(Ordering::Acquire) {
            // Width is set by `arm_seam`: 64 frames for passthrough seams and same-family
            // switches, 960 frames for Raw <-> Processed.
            let len = match state.fade_len.load(Ordering::Acquire) as usize {
                0 => OUTPUT_DECLICK_FRAMES,
                len => len.min(DECLICK_HISTORY_FRAMES),
            };
            let position = state.fade_pos.load(Ordering::Acquire) as usize;
            let remaining = len.saturating_sub(position);
            let count = remaining.min(frames);
            for channel in 0..channels {
                let plane = output.pointer(channel);
                if plane.is_null() {
                    continue;
                }
                let equal_power = state.fade_curve.load(Ordering::Acquire) != 0;
                for index in 0..count {
                    let t = (position + index + 1) as f32 / len as f32;
                    let old = f32::from_bits(
                        state.fade_from[channel][position + index].load(Ordering::Relaxed),
                    );
                    // SAFETY: `index < frames`; the caller guarantees the plane is that long.
                    let current = unsafe { *plane.add(index) };
                    // Weights differ per seam, see `Seam::uses_equal_power`.
                    let mixed = if equal_power {
                        let (out_gain, in_gain) = crate::render::crossfade::equal_power(t);
                        old * out_gain + current * in_gain
                    } else {
                        old * (1.0 - t) + current * t
                    };
                    unsafe {
                        *plane.add(index) = mixed;
                    }
                }
            }
            let next = position + count;
            state.fade_pos.store(next as u32, Ordering::Release);
            if next >= len {
                state.fade_active.store(false, Ordering::Release);
            }
        }
        // Save this block's tail for the next source switch. Invariant: `tail[0]` is the
        // oldest of the last 64 frames, `tail[63]` the newest. For blocks shorter than 64
        // frames, shift the history left and append; zero-padding on the right would add a
        // step at every seam on short-block hosts.
        if frames >= DECLICK_HISTORY_FRAMES {
            let start = frames - DECLICK_HISTORY_FRAMES;
            for channel in 0..channels {
                let plane = output.pointer(channel);
                if plane.is_null() {
                    continue;
                }
                for index in 0..DECLICK_HISTORY_FRAMES {
                    unsafe {
                        state.tail[channel][index]
                            .store((*plane.add(start + index)).to_bits(), Ordering::Relaxed);
                    }
                }
            }
        } else {
            let written = frames;
            for channel in 0..channels {
                let plane = output.pointer(channel);
                if plane.is_null() {
                    continue;
                }
                for index in 0..(DECLICK_HISTORY_FRAMES - written) {
                    let value = state.tail[channel][index + written].load(Ordering::Relaxed);
                    state.tail[channel][index].store(value, Ordering::Relaxed);
                }
                for index in 0..written {
                    unsafe {
                        state.tail[channel][DECLICK_HISTORY_FRAMES - written + index]
                            .store((*plane.add(index)).to_bits(), Ordering::Relaxed);
                    }
                }
            }
        }

        // Mono bus: mirror channel 0's tail into channel 1. `arm_seam` fade state is stereo
        // (indexes 0/1 unconditionally); without the mirror it would crossfade against
        // leftovers from the previous playback.
        if channels == 1 {
            for index in 0..DECLICK_HISTORY_FRAMES {
                let value = state.tail[0][index].load(Ordering::Relaxed);
                state.tail[1][index].store(value, Ordering::Relaxed);
            }
        }

        // B0: record this block's shape in the ledger (audio thread: atomics only). Done last
        // so `max_step` measures the already declicked samples the user hears.
        self.record_click_sample(
            stream,
            kind as u8,
            armed,
            first_kind.is_none(),
            output,
            frames,
        );
    }

    /// Gate-off declick: fades the previous block's tail to zero over the first
    /// `min(frames, OUTPUT_DECLICK_FRAMES)` frames and writes zero for the rest, then clears
    /// the tail. It fills the whole block itself, so callers must NOT call `clear_outputs`.
    ///
    /// # Safety
    /// `output` must be a valid VST3 output bus for this callback; `frames` must not exceed
    /// its plane length.
    pub(crate) unsafe fn apply_gate_fade_out(
        &self,
        stream: ProcessStream,
        output: &mut crate::audio_block::OutputBus<'_>,
        frames: usize,
    ) {
        if frames == 0 || output.num_channels == 0 {
            return;
        }
        let Some(state) = self.declick.get(stream.index()) else {
            return;
        };
        let declared = output.num_channels;
        let fade = frames.min(OUTPUT_DECLICK_FRAMES);
        // `tail[0]` is oldest, `[63]` newest; a short-block fade must start at the newest
        // `fade` frames, else the boundary still jumps from old samples to zero.
        let base = DECLICK_HISTORY_FRAMES - fade;
        let mut any_signal = false;
        for channel in 0..declared {
            let plane = output.pointer(channel);
            if plane.is_null() {
                continue;
            }
            if channel < 2 {
                for index in 0..fade {
                    let old =
                        f32::from_bits(state.tail[channel][base + index].load(Ordering::Relaxed));
                    if old != 0.0 {
                        any_signal = true;
                    }
                    // Divide by `fade`, not the constant: blocks under 64 frames must still
                    // reach zero inside the block.
                    let gain = 1.0 - (index + 1) as f32 / fade as f32;
                    // SAFETY: index < fade <= frames.
                    unsafe { *plane.add(index) = old * gain };
                }
                for index in fade..frames {
                    // SAFETY: index < frames.
                    unsafe { *plane.add(index) = 0.0 };
                }
            } else {
                // SAFETY: as above; later planes of a multichannel bus have no tail, write zero.
                unsafe { std::ptr::write_bytes(plane, 0, frames) };
            }
        }
        // Report the silence flag from the actual output: when the tail was already zero the
        // block is truly silent and the host can skip downstream work.
        output.set_silence_flags(if any_signal {
            0
        } else {
            crate::audio_abi::silence_mask(declared)
        });
        // Clear the whole history, not just the oldest 64 frames: the fade reads the newest
        // segment (`base = history len - fade`); clearing only the oldest would replay the
        // frozen tail every block and hum.
        for channel in 0..declared.min(2) {
            for index in 0..DECLICK_HISTORY_FRAMES {
                state.tail[channel][index].store(0, Ordering::Relaxed);
            }
        }
        state.fade_active.store(false, Ordering::Release);
        // Not 0: `primed_kind == 0` means "never output", so the next block would be output
        // as-is right after a faded-to-zero block, and the jump to full content clicks.
        // PassThrough makes `apply_output_declick` treat `fade_from` as zero, so the next
        // block fades in linearly.
        state.primed_kind.store(
            u32::from(CaptureOutput::PassThrough.code()),
            Ordering::Release,
        );
        state.last_token.store(0, Ordering::Release);
        // This block is already declicked: `force_declick` is one-shot and normally consumed
        // in `apply_output_declick`; the gate path skips that, so consume it here or it leaks
        // into the next block and declicks a second time when content resumes.
        self.force_declick[stream.index()].store(false, Ordering::Release);
    }
}
