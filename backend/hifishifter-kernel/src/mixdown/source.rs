//! Source geometry: which frames a clip reads, host PCM windows and their validation.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown/source.md

use std::sync::Arc;

/// The set of frames a clip reads from its source (absolute source-domain frames). One
/// function decides it for both kernel and caller (see docs page).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceRead {
    /// The clip reads no source sample (window outside the media / media too short).
    None,
    /// Reads the `range`.
    Frames(std::ops::Range<usize>),
    /// Needs the whole media: after loop wrapping the frame set is no longer one interval.
    WholeMedia,
}

/// Geometry of the loop-source tiled segment: `(clip-local offset in seconds of the window
/// start, absolute anchor of the first frame, consumed source frames)`.
///
/// Loop wraps modulo the whole file (forward `floor_mod(anchor + f, D)`, reverse
/// `floor_mod(anchor - 1 - f, D)`), and only the export window intersected with the clip is
/// materialized, with the window start quantized to a 1 s grid. One function must provide these
/// numbers for segment building, formant cache key and fade/curve phase (see docs page).
pub fn clip_loop_tile(
    clip: &crate::state::Clip,
    in_rate: u32,
    total_frames: usize,
    window: (f64, f64),
) -> (f64, i64, usize) {
    let (start_sec, end_sec) = window;
    let rate = f64::from(in_rate.max(1));
    let total_sec = total_frames as f64 / rate;
    let playback_rate = {
        let value = clip.playback_rate as f64;
        if value.is_finite() && value > 0.0 {
            value
        } else {
            1.0
        }
    };
    let anchor_frame: i64 = if clip.reversed {
        (clip.source_end_sec.min(total_sec) * rate).round() as i64
    } else {
        (clip.source_start_sec * rate).round() as i64
    };
    // Quantize window start/end to a fixed 1 s grid.
    const LOOP_SEG_QUANTUM_SEC: f64 = 1.0;
    let clip_start_sec = clip.start_sec.max(0.0);
    let clip_timeline_len_sec = clip.length_sec.max(0.0);
    let local_start = (start_sec - clip_start_sec).max(0.0);
    let local_end = (end_sec - clip_start_sec).min(clip_timeline_len_sec);
    let q_start = (local_start - local_start % LOOP_SEG_QUANTUM_SEC).max(0.0);
    let q_end = ((local_end / LOOP_SEG_QUANTUM_SEC).ceil() * LOOP_SEG_QUANTUM_SEC)
        .min(clip_timeline_len_sec.max(0.0));
    let seg_len = (q_end - q_start).max(0.0);
    let skip_src_frames = (q_start * playback_rate * rate).round() as i64;
    let advanced_anchor = if clip.reversed {
        anchor_frame - skip_src_frames
    } else {
        anchor_frame + skip_src_frames
    };
    let out_source_frames = ((seg_len * playback_rate * rate).ceil().max(2.0)) as usize;
    (q_start, advanced_anchor, out_source_frames)
}

/// The source frame interval a clip reads: the single criterion shared by kernel slicing and
/// the caller's window fetch.
///
/// `window` is the project time window (seconds) of this render. The non-Loop read set does not
/// depend on it; the Loop tiled segment slides with it, see [`clip_loop_tile`]. Loop needs the
/// whole media only when wrapping makes the set `[a, D) U [0, b)` (see docs page).
pub fn clip_source_read(
    clip: &crate::state::Clip,
    in_rate: u32,
    total_frames: usize,
    window: (f64, f64),
) -> SourceRead {
    if in_rate == 0 || total_frames < 2 {
        return SourceRead::None;
    }
    let total_sec = total_frames as f64 / f64::from(in_rate);
    let (win_start_sec, win_end_sec) = crate::state::clip_playback_window_sec(clip);
    let slice_start_sec = win_start_sec.max(0.0);
    let src_end_limit_sec = win_end_sec.min(total_sec).max(slice_start_sec);
    let rate = f64::from(in_rate);
    if !clip.loop_enabled {
        // Non-Loop: slice by consumption window (forward [ss, ss+len*r), reverse [se-len*r, se),
        // clamped to the media; out-of-domain parts become leading/tail silence).
        if src_end_limit_sec - slice_start_sec <= 1e-9 {
            return SourceRead::None;
        }
        let first = (slice_start_sec * rate).floor().max(0.0) as usize;
        let last = (src_end_limit_sec * rate).ceil().max(first as f64) as usize;
        let last = last.min(total_frames);
        if last <= first {
            return SourceRead::None;
        }
        return SourceRead::Frames(first..last);
    }
    let (_, anchor, consumed) = clip_loop_tile(clip, in_rate, total_frames, window);
    if consumed >= total_frames {
        // A full lap or more: every source frame is read.
        return SourceRead::WholeMedia;
    }
    let total = total_frames as i64;
    if clip.reversed {
        // Reverse walks `consumed` frames down from anchor-1; crossing 0 wraps to the end.
        let last = (anchor - 1).rem_euclid(total) as usize;
        if last + 1 >= consumed {
            SourceRead::Frames((last + 1 - consumed)..(last + 1))
        } else {
            SourceRead::WholeMedia
        }
    } else {
        let first = anchor.rem_euclid(total) as usize;
        if first + consumed <= total_frames {
            SourceRead::Frames(first..(first + consumed))
        } else {
            SourceRead::WholeMedia
        }
    }
}

pub fn clip_duration_sec_from_wav(sample_rate: u32, channels: u16, pcm: &[f32]) -> Option<f64> {
    let ch = channels as usize;
    if ch == 0 {
        return None;
    }
    media_duration_sec(sample_rate, channels, pcm.len() / ch)
}

/// Total media duration (seconds), from the total frame count regardless of the fetched
/// window (see docs page).
pub fn media_duration_sec(sample_rate: u32, channels: u16, total_frames: usize) -> Option<f64> {
    if sample_rate == 0 || channels == 0 || total_frames == 0 {
        return None;
    }
    Some(total_frames as f64 / sample_rate as f64)
}

/// Host-authorized interleaved PCM window; the source identity is only for mapping and is never
/// opened as a file path.
///
/// `total_frames` (media length and wrap modulus) and `origin_frame` (source frame of
/// `samples[0]`) are explicit so a short region does not pay memory for the whole source.
/// [`Self::slice`] fails on out-of-range reads instead of clamping or zero padding; the window
/// size comes from [`clip_source_read`] (see docs page).
#[derive(Debug, Clone)]
pub struct MixdownPcm {
    pub sample_rate: u32,
    pub channels: u16,
    /// Total frames of the whole media (not `samples.len() / channels`).
    pub total_frames: usize,
    /// Source frame number of `samples[0]`.
    pub origin_frame: usize,
    /// Interleaved samples of this window; length = window frames x `channels`.
    pub samples: Arc<Vec<f32>>,
    /// Content identity: the only source of the DSP single-flight key and processor cache key,
    /// independent of which window was fetched.
    pub identity: SourceIdentity,
}

/// Content identity of a source: a host-declared generation (`version`) plus an existing
/// content fingerprint (`stamp`), instead of hashing all samples (see docs page).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceIdentity {
    /// Host-declared content generation (0 = never changed).
    pub version: u64,
    /// Generation fingerprint: catches "same generation but content rewritten in place".
    pub stamp: u64,
}

impl MixdownPcm {
    /// Whole media (window = everything): convenience constructor for the file entry and tests.
    pub fn whole(
        sample_rate: u32,
        channels: u16,
        samples: Vec<f32>,
        identity: SourceIdentity,
    ) -> Self {
        let total_frames = samples.len() / usize::from(channels.max(1));
        Self {
            sample_rate,
            channels,
            total_frames,
            origin_frame: 0,
            samples: Arc::new(samples),
            identity,
        }
    }

    /// Frames in this window.
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels)
    }

    /// Source frame interval covered by this window.
    pub fn window(&self) -> std::ops::Range<usize> {
        self.origin_frame..self.origin_frame + self.frames()
    }

    /// Source frames `[start, end)`; an error when the window does not cover them.
    pub fn slice(&self, start: usize, end: usize) -> Result<&[f32], String> {
        window_slice(
            &self.samples,
            usize::from(self.channels),
            self.window(),
            start,
            end,
        )
    }
}

/// Takes a sub-slice from an interleaved buffer by source frame number. Shared by the host
/// entry ([`MixdownPcm`]) and the file entry: out of range is always an error, never clamped.
fn window_slice(
    samples: &[f32],
    channels: usize,
    window: std::ops::Range<usize>,
    start: usize,
    end: usize,
) -> Result<&[f32], String> {
    if channels == 0 {
        return Err("invalid host PCM channels".into());
    }
    if start >= end {
        return Err(format!("empty host PCM read [{start}, {end})"));
    }
    if start < window.start || end > window.end {
        return Err(format!(
            "host PCM window does not cover [{start}, {end}): have [{}, {})",
            window.start, window.end
        ));
    }
    Ok(&samples[(start - window.start) * channels..(end - window.start) * channels])
}

/// A source as the kernel sees it: interleaved samples plus their position in the media frame
/// domain. Host and file entries converge here, so slicing, wrapping and duration each have one
/// criterion.
pub(super) struct SourceWindow {
    pub(super) sample_rate: u32,
    pub(super) channels: usize,
    pub(super) total_frames: usize,
    pub(super) origin_frame: usize,
    pub(super) samples: Arc<Vec<f32>>,
}

impl SourceWindow {
    pub(super) fn from_host(source: &MixdownPcm) -> Self {
        Self {
            sample_rate: source.sample_rate,
            channels: usize::from(source.channels),
            total_frames: source.total_frames,
            origin_frame: source.origin_frame,
            samples: Arc::clone(&source.samples),
        }
    }

    /// Whole media (file entry: the decoded result is everything).
    pub(super) fn whole(sample_rate: u32, channels: u16, samples: Arc<Vec<f32>>) -> Self {
        let channels = usize::from(channels.max(1));
        let total_frames = samples.len() / channels;
        Self {
            sample_rate,
            channels,
            total_frames,
            origin_frame: 0,
            samples,
        }
    }

    pub(super) fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1)
    }

    /// Whether this buffer is the whole media (the only input shape loop wrapping accepts).
    pub(super) fn covers_whole_media(&self) -> bool {
        self.origin_frame == 0 && self.frames() == self.total_frames
    }

    pub(super) fn slice(&self, want: std::ops::Range<usize>) -> Result<&[f32], String> {
        window_slice(
            &self.samples,
            self.channels,
            self.origin_frame..self.origin_frame + self.frames(),
            want.start,
            want.end,
        )
    }
}

/// Validates the host audio boundary: no zero-channel division, partial frames or non-finite
/// samples reach native DSP.
pub(super) fn validate_host_pcm(source: &MixdownPcm) -> Result<(), String> {
    if source.sample_rate == 0 || source.sample_rate > i32::MAX as u32 {
        return Err("invalid host PCM sample rate".into());
    }
    if !(1..=2).contains(&source.channels) {
        return Err("invalid host PCM channels".into());
    }
    let channels = usize::from(source.channels);
    // "At least two frames" applies to the media, not the window: a 1-frame source is
    // meaningless (resampling and fades need two), but a 1-frame window is legal.
    if source.total_frames < 2 {
        return Err("invalid host PCM length".into());
    }
    if !source.samples.len().is_multiple_of(channels) || source.frames() == 0 {
        return Err("invalid host PCM window length".into());
    }
    if source.origin_frame.saturating_add(source.frames()) > source.total_frames {
        return Err("host PCM window exceeds the media".into());
    }
    if source.samples.iter().any(|sample| !sample.is_finite()) {
        return Err("invalid host PCM non-finite sample".into());
    }
    Ok(())
}
