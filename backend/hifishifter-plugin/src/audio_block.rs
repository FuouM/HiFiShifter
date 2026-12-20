//! Host-ABI-independent sample plane view of one audio block.
//!
//! Design notes: docs/backend/hifishifter-plugin/audio_block.md

use crate::audio_abi::BufferError;

/// Output planes of one audio block. The silence mask is a `&mut u64` write outlet because
/// it lives in different places per format.
pub struct OutputBus<'a> {
    /// Host-declared channel count; may exceed 2 (only the first two are processed, the rest
    /// stay silent).
    pub num_channels: usize,
    pointers: &'a mut [*mut f32],
    silence: &'a mut u64,
}

impl<'a> OutputBus<'a> {
    /// Builds from the host's plane pointer array and the silence-mask outlet. The mask starts
    /// as "all silent" (the only honest initial value) and each write point clears bits for the
    /// non-zero samples it really wrote.
    pub fn new(pointers: &'a mut [*mut f32], silence: &'a mut u64) -> Self {
        *silence = crate::audio_abi::silence_mask(pointers.len());
        Self {
            num_channels: pointers.len(),
            pointers,
            silence,
        }
    }

    pub fn pointer(&self, channel: usize) -> *mut f32 {
        self.pointers
            .get(channel)
            .copied()
            .unwrap_or(std::ptr::null_mut())
    }

    /// First two channels only (the internal snapshot is stereo).
    pub fn channels(&self) -> usize {
        self.num_channels.min(2)
    }

    pub fn set_silence_flags(&mut self, value: u64) {
        *self.silence = value;
    }
}

/// Reading of one output-fully-written audit: whether any frame was never written, and which
/// planes could not be pre-filled because they share memory with the input.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BufferAudit {
    /// Largest declared channel count (including aliased planes).
    pub channels: usize,
    /// Frames still NaN (non-aliased planes only).
    pub unwritten: usize,
    /// Planes skipped because they overlap an input plane.
    pub aliased: usize,
}

/// Input planes of one audio block. Holds the pointer-array address by value, not a reference:
/// under an in-place host it aliases [`OutputBus`], and a shared reference would be an alias.
#[derive(Clone, Copy)]
pub struct InputBus {
    pointers: *const *mut f32,
    pub num_channels: usize,
}

impl InputBus {
    /// Builds from the host's input plane pointer array.
    ///
    /// # Safety
    /// `pointers` is null or points to at least `num_channels` valid pointers that stay valid
    /// during this callback.
    pub unsafe fn new(pointers: *const *mut f32, num_channels: usize) -> Self {
        Self {
            pointers,
            num_channels,
        }
    }

    pub fn empty() -> Self {
        Self {
            pointers: std::ptr::null(),
            num_channels: 0,
        }
    }

    /// Read pointer of plane `channel`; null when out of range or inactive. `silence_flags` is
    /// ignored on purpose (see `audio_abi::capture_view`).
    pub fn pointer(&self, channel: usize) -> *mut f32 {
        if channel >= self.num_channels || self.pointers.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: the constructor contract guarantees at least `num_channels` valid pointers.
        unsafe { *self.pointers.add(channel) }
    }

    pub fn channels(&self) -> usize {
        self.num_channels.min(2)
    }

    /// Read-only view of the first two channels (layered copy mixes the host's original in).
    /// The lifetime is the caller's to promise in the unsafe contract: `self` does not borrow
    /// the host buffers.
    ///
    /// # Safety
    /// Non-null planes hold at least `frames` readable frames; the returned slices must not
    /// leave this callback.
    pub unsafe fn planes<'a>(&self, frames: usize) -> [Option<&'a [f32]>; 2] {
        let mut planes: [Option<&'a [f32]>; 2] = [None, None];
        if frames == 0 {
            return planes;
        }
        for channel in 0..self.channels() {
            let plane = self.pointer(channel);
            if plane.is_null() {
                continue;
            }
            // SAFETY: the caller guarantees non-null planes hold at least `frames` readable frames.
            planes[channel] = Some(unsafe { std::slice::from_raw_parts(plane, frames) });
        }
        planes
    }
}

/// One audio block: the sample plane view beside the timing facts. `frames` and `mode` are
/// here so both formats read the same fact once.
pub struct AudioBlock<'a> {
    pub frames: usize,
    /// Process mode (same values for VST3/CLAP: 0 = realtime, 1 = prefetch, 2 = offline).
    pub mode: i32,
    pub input: InputBus,
    pub output: OutputBus<'a>,
    /// Whether input and output share one bus struct (in-place host). The silence mask lives in
    /// that struct, so writing "all silent" in-place would be read back by our own capture as
    /// "no input"; skipping it costs nothing.
    pub in_place: bool,
}

impl<'a> AudioBlock<'a> {
    pub fn is_offline(&self) -> bool {
        self.mode == 2
    }

    /// Zeroes the output planes and writes the "all silent" mask by channel count (not in
    /// place, see [`AudioBlock::in_place`]). Uses `num_channels`, not 2: clamping would leave
    /// channels 3..N with stale data from the previous callback.
    pub fn clear_output(&mut self) {
        let frames = self.frames;
        if self.output.num_channels == 0 {
            self.output.set_silence_flags(0);
            return;
        }
        for channel in 0..self.output.num_channels {
            let plane = self.output.pointer(channel);
            if plane.is_null() {
                continue;
            }
            // SAFETY: the contract guarantees non-null planes hold `frames` writable samples.
            unsafe { std::ptr::write_bytes(plane, 0, frames) };
        }
        if !self.in_place {
            self.output
                .set_silence_flags(crate::audio_abi::silence_mask(self.output.num_channels));
        }
    }

    /// Whether output plane `channel` shares memory with any input plane. Checked per plane
    /// (not only `in_place`) and by byte range (not pointer equality); see the design notes.
    fn output_plane_aliases_input(&self, channel: usize) -> bool {
        let frames = self.frames;
        if frames == 0 {
            return false;
        }
        let output = self.output.pointer(channel);
        if output.is_null() {
            return false;
        }
        let bytes = frames.saturating_mul(std::mem::size_of::<f32>());
        let output_start = output as usize;
        let output_end = output_start.saturating_add(bytes);
        // Iterate all declared input channels, not `channels()`: an output plane 3..N overlapping
        // any input plane would also corrupt host memory.
        (0..self.input.num_channels).any(|input_channel| {
            let input = self.input.pointer(input_channel);
            if input.is_null() {
                return false;
            }
            let input_start = input as usize;
            let input_end = input_start.saturating_add(bytes);
            output_start < input_end && input_start < output_end
        })
    }

    /// Pre-fills the output planes with NaN (the audit sentinel of the "high" verbosity) and
    /// returns the number of aliased planes skipped (they must be skipped: the diagnostic must
    /// never change the behaviour it diagnoses). See the design notes.
    pub fn poison_outputs(&mut self) -> usize {
        let frames = self.frames;
        let mut aliased = 0_usize;
        for channel in 0..self.output.num_channels {
            let plane = self.output.pointer(channel);
            if plane.is_null() {
                continue;
            }
            if self.output_plane_aliases_input(channel) {
                aliased += 1;
                continue;
            }
            for index in 0..frames {
                // SAFETY: the contract guarantees non-null planes hold `frames` writable samples.
                unsafe { *plane.add(index) = f32::NAN };
            }
        }
        aliased
    }

    /// Scans the output planes: largest declared channel count, frames still NaN, aliased planes
    /// skipped. Aliased planes are not counted as unwritten (see [`Self::poison_outputs`]).
    pub fn count_unwritten(&self) -> BufferAudit {
        let frames = self.frames;
        let mut unwritten = 0_usize;
        let mut channels = 0_usize;
        let mut aliased = 0_usize;
        for channel in 0..self.output.num_channels {
            let plane = self.output.pointer(channel);
            if plane.is_null() {
                continue;
            }
            channels = channels.max(channel + 1);
            if self.output_plane_aliases_input(channel) {
                aliased += 1;
                continue;
            }
            for index in 0..frames {
                // SAFETY: non-null planes hold at least `frames` readable samples.
                if unsafe { *plane.add(index) }.is_nan() {
                    unwritten += 1;
                }
            }
        }
        BufferAudit {
            channels,
            unwritten,
            aliased,
        }
    }

    /// Zeroes non-finite samples in non-aliased output planes and returns the count. The last
    /// safety net, called only when the audit found unwritten frames: the host must never
    /// receive NaN. Aliased planes belong to the input and are not touched.
    pub fn sanitize_non_finite_outputs(&mut self) -> usize {
        let frames = self.frames;
        let mut scrubbed = 0_usize;
        for channel in 0..self.output.num_channels {
            let plane = self.output.pointer(channel);
            if plane.is_null() {
                continue;
            }
            if self.output_plane_aliases_input(channel) {
                continue;
            }
            for index in 0..frames {
                // SAFETY: non-null planes hold at least `frames` readable and writable samples.
                unsafe {
                    let sample = plane.add(index);
                    if !(*sample).is_finite() {
                        *sample = 0.0;
                        scrubbed += 1;
                    }
                }
            }
        }
        scrubbed
    }

    /// Copies input to output unchanged (fallback for a pure editor role and unknown process
    /// modes). Reads both sources before writing each frame, so same-buffer and swapped-plane
    /// aliasing both work. `silence_flags` is ignored as in [`InputBus::pointer`].
    ///
    /// # Safety
    /// Non-null input planes are readable and non-null output planes writable for `frames`
    /// frames; partial overlap (neither the same address nor a full plane swap) is rejected by
    /// the check below.
    pub unsafe fn pass_through(&mut self) -> Result<(), BufferError> {
        let frames = self.frames;
        if self.output.num_channels == 0 {
            self.output.set_silence_flags(0);
            return Ok(());
        }
        let channels = self.output.channels();
        let input_channels = self.input.channels();
        let sources: [*mut f32; 2] = std::array::from_fn(|channel| {
            if input_channels == 0 {
                std::ptr::null_mut()
            } else {
                self.input
                    .pointer(if input_channels == 1 { 0 } else { channel })
            }
        });
        let targets: [*mut f32; 2] = std::array::from_fn(|channel| {
            if channel < channels {
                self.output.pointer(channel)
            } else {
                std::ptr::null_mut()
            }
        });
        let bytes = frames * std::mem::size_of::<f32>();
        for source in sources {
            for target in targets {
                if source.is_null() || target.is_null() || source == target {
                    continue;
                }
                let a = source as usize;
                let b = target as usize;
                if a < b.saturating_add(bytes) && b < a.saturating_add(bytes) {
                    return Err(BufferError::UnsupportedFormat);
                }
            }
        }
        for frame in 0..frames {
            let values = sources.map(|source| {
                if source.is_null() {
                    0.0
                } else {
                    // SAFETY: non-null input planes hold at least `frames` readable frames.
                    unsafe { *source.add(frame) }
                }
            });
            if channels == 1 {
                let mono = if input_channels >= 2 {
                    (values[0] + values[1]) * 0.5
                } else {
                    values[0]
                };
                if !targets[0].is_null() {
                    // SAFETY: non-null output planes hold at least `frames` writable frames.
                    unsafe { targets[0].add(frame).write(mono) };
                }
            } else {
                for channel in 0..channels {
                    if !targets[channel].is_null() {
                        // SAFETY: as above.
                        unsafe {
                            targets[channel].add(frame).write(values[channel]);
                        }
                    }
                }
            }
        }
        let silence = (0..channels).fold(0, |flags, channel| {
            if sources[channel].is_null() || targets[channel].is_null() {
                flags | (1 << channel)
            } else {
                flags
            }
        });
        self.output.set_silence_flags(silence);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
