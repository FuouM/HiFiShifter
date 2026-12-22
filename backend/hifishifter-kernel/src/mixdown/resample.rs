//! Interleaved resampling, frame reversal and loop-source tiling helpers.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown/resample.md

pub fn linear_resample_interleaved(
    input: &[f32],
    channels: usize,
    in_rate: u32,
    out_rate: u32,
) -> Vec<f32> {
    if input.is_empty() || channels == 0 {
        return vec![];
    }
    if in_rate == out_rate {
        return input.to_vec();
    }

    let in_frames = input.len() / channels;
    if in_frames < 2 {
        return input.to_vec();
    }

    let ratio = out_rate as f64 / in_rate as f64;
    let out_frames = ((in_frames as f64) * ratio).round().max(1.0) as usize;
    let mut out = vec![0.0f32; out_frames * channels];

    for of in 0..out_frames {
        let t_in = (of as f64) / ratio;
        let mut i0 = t_in as usize; // floor
        let frac = (t_in - (i0 as f64)) as f32;
        i0 = i0.min(in_frames - 1); // clamp the upper bound
        let i1 = (i0 + 1).min(in_frames - 1);

        // Hoist the multiplication base out of the channel loop.
        let base0 = i0 * channels;
        let base1 = i1 * channels;
        let out_base = of * channels;

        for ch in 0..channels {
            let a = input[base0 + ch];
            let b = input[base1 + ch];
            out[out_base + ch] = a + (b - a) * frac;
        }
    }

    out
}

pub fn reverse_interleaved_frames(samples: &mut [f32], channels: usize) {
    if channels == 0 {
        return;
    }
    let frames = samples.len() / channels;
    for i in 0..(frames / 2) {
        let li = i * channels;
        let ri = (frames - 1 - i) * channels;
        for ch in 0..channels {
            samples.swap(li + ch, ri + ch);
        }
    }
}

/// Loop source: builds a segment from the full media PCM that wraps modulo the whole file.
///
/// For consumed source frame f: forward `idx(f) = floor_mod(anchor + f, total)`, reverse
/// `idx(f) = floor_mod(anchor - 1 - f, total)`; the forward anchor is `round(source_start *
/// in_rate)`, the reverse anchor `round(source_end * in_rate)` (exclusive end). Output stays in
/// natural time order (reverse is already in the decreasing indices). Copied in `extend_from_slice`
/// chunks between wrap points instead of per-frame modulo.
pub fn build_loop_tiled_segment(
    pcm: &[f32],
    channels: usize,
    anchor_frame_exclusive: i64,
    reversed: bool,
    out_source_frames: usize,
) -> Vec<f32> {
    let mut out = Vec::new();
    if channels == 0 || pcm.is_empty() {
        return out;
    }
    let total = (pcm.len() / channels) as i64;
    if total <= 0 {
        return out;
    }
    out.reserve(out_source_frames.saturating_mul(channels));
    // Start index (source frame of the first written frame, normalized into [0, total)):
    let mut idx = if reversed {
        (anchor_frame_exclusive - 1).rem_euclid(total)
    } else {
        anchor_frame_exclusive.rem_euclid(total)
    };
    let mut remaining = out_source_frames as i64;
    while remaining > 0 {
        // Frames copyable contiguously: min(distance to the file edge, remaining need).
        // Forward runs upward [idx, idx+run); reverse runs downward [idx-run+1, idx] (frame order
        // is then reversed in place, keeping samples within a frame paired).
        let run = if reversed {
            (idx + 1).min(remaining)
        } else {
            (total - idx).min(remaining)
        };
        let (base, end_base) = if reversed {
            let start_frame = (idx + 1 - run) as usize;
            (start_frame * channels, (idx as usize + 1) * channels)
        } else {
            (
                (idx as usize) * channels,
                (idx as usize + run as usize) * channels,
            )
        };
        out.extend_from_slice(&pcm[base..end_base]);
        if reversed {
            // Reverse the frame order of the just-appended run in place (channels swap as a unit).
            let len = out.len();
            let block = &mut out[len - (run as usize) * channels..];
            let half = run as usize / 2;
            for f in 0..half {
                let a = f * channels;
                let b = (run as usize - 1 - f) * channels;
                for c in 0..channels {
                    block.swap(a + c, b + c);
                }
            }
        }
        remaining -= run;
        // Advance and wrap (forward past the end returns to 0; reverse past 0 returns to the end).
        idx = if reversed {
            (idx - run).rem_euclid(total)
        } else {
            (idx + run) % total
        };
    }
    out
}
