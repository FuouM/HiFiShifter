//! File entry: mix, optional Mono downmix, then chunked encode with cancel and progress.

use super::options::{mixdown_cancelled, MixdownOptions, MixdownResult, ProgressCallback};
use super::progress::{report_shared, ProgressThrottle, MIX_PHASE_END};
use super::{render_mixdown_internal, MixdownPcm};
use crate::encode::{create_encoder, ChannelMode, EncodeError};
use crate::error_code::ErrorCode;
use crate::state::TimelineState;
use crate::util::numeric::clamp11;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Renders the timeline and writes it in the format of `opts.output` (WAV / MP3 / FLAC).
///
/// After the mix yields interleaved f32, an optional Mono downmix runs and
/// the matching `crate::encode` encoder quantizes, encodes and writes. On cancel the partial
/// file is deleted and `export_cancelled` is returned.
pub fn render_mixdown_to_file(
    timeline: &TimelineState,
    output_path: &Path,
    opts: MixdownOptions,
) -> Result<MixdownResult, String> {
    render_to_file(timeline, output_path, opts, None)
}

/// [`render_mixdown_to_file`] over host PCM, with the source rules of
/// [`super::render_mixdown_with_pcm`].
pub fn render_mixdown_to_file_with_pcm(
    timeline: &TimelineState,
    output_path: &Path,
    opts: MixdownOptions,
    sources: &HashMap<String, MixdownPcm>,
) -> Result<MixdownResult, String> {
    render_to_file(timeline, output_path, opts, Some(sources))
}

fn render_to_file(
    timeline: &TimelineState,
    output_path: &Path,
    opts: MixdownOptions,
    sources: Option<&HashMap<String, MixdownPcm>>,
) -> Result<MixdownResult, String> {
    if mixdown_cancelled(&opts) {
        return Err(ErrorCode::ExportCancelled.code().to_string());
    }

    // Phases: mix 0..0.92, encode 0.92..1.0. The throttle is shared between both phases and so
    // guarantees monotonicity across them.
    let throttle = Arc::new(Mutex::new(ProgressThrottle::new(opts.progress.clone())));
    report_shared(&throttle, 0.0, true);

    // Mix phase: the `0..1` mix ratio is mapped to `0..MIX_PHASE_END` for the shared throttle.
    let mut mix_opts = opts.clone();
    mix_opts.progress = Some(ProgressCallback::new({
        let throttle = Arc::clone(&throttle);
        move |mix_fraction: f64| {
            report_shared(
                &throttle,
                mix_fraction.clamp(0.0, 1.0) * MIX_PHASE_END,
                false,
            );
        }
    }));

    let (out_rate, out_channels, duration_sec, mix) =
        render_mixdown_internal(timeline, mix_opts, sources)?;

    if mixdown_cancelled(&opts) {
        return Err(ErrorCode::ExportCancelled.code().to_string());
    }

    // End of the mix phase: force-report the boundary so the throttle cannot swallow it.
    report_shared(&throttle, MIX_PHASE_END, true);

    // Mono downmix happens before the encode fork, outside the mix core (which is always stereo).
    let (mix, channels) = match opts.output.channel_mode {
        ChannelMode::Stereo => (mix, out_channels),
        ChannelMode::Mono => {
            if out_channels >= 2 {
                let nch = out_channels as usize;
                let mut mono = vec![0.0f32; mix.len() / nch];
                for (frame, chunk) in mix.chunks_exact(nch).enumerate() {
                    let sum: f32 = chunk.iter().sum();
                    mono[frame] = clamp11(sum / nch as f32);
                }
                (mono, 1u16)
            } else {
                (mix, out_channels)
            }
        }
    };

    let mut encoder = create_encoder(
        output_path,
        &opts.output,
        channels,
        out_rate,
        opts.cancel_flag.clone(),
    )
    .map_err(|e| e.to_string())?;

    // Push in chunks and honor cancel between them (WAV writes incrementally; MP3/FLAC buffer in
    // memory). WAV truncates/creates the target in create_encoder; MP3/FLAC write once in
    // finish(). So before that MP3/FLAC must not delete anything on cancel/failure: an overwrite
    // export would destroy the user's previous result.
    let mut output_touched = matches!(opts.output.format, crate::encode::OutputFormat::Wav);
    let encode_result: Result<u64, EncodeError> = {
        let chunk_samples = 8192usize * channels as usize;
        let mut offset = 0usize;
        loop {
            if mixdown_cancelled(&opts) {
                break Err(EncodeError::Cancelled);
            }
            let end = (offset + chunk_samples).min(mix.len());
            if let Err(e) = encoder.push(&mix[offset..end]) {
                break Err(e);
            }
            offset = end;
            // Encode-phase progress (throttled; monotonic `offset` => monotonic progress).
            report_shared(
                &throttle,
                MIX_PHASE_END + (offset as f64 / mix.len().max(1) as f64) * (1.0 - MIX_PHASE_END),
                false,
            );
            if offset >= mix.len() {
                output_touched = true;
                break encoder.finish().map(|summary| summary.bytes_written);
            }
        }
    };

    match encode_result {
        Ok(bytes_written) => {
            report_shared(&throttle, 1.0, true);
            let mut peak_linear = 0.0f32;
            let mut clipped_samples = 0u64;
            for sample in &mix {
                if sample.is_finite() {
                    let abs = sample.abs();
                    if abs > peak_linear {
                        peak_linear = abs;
                    }
                    if abs > 1.0 {
                        clipped_samples += 1;
                    }
                }
            }
            Ok(MixdownResult {
                sample_rate: out_rate,
                duration_sec,
                channels,
                bytes_written,
                peak_linear,
                clipped_samples,
                sample_frames: mix.len() as u64 / channels.max(1) as u64,
            })
        }
        Err(e) => {
            if output_touched {
                let _ = std::fs::remove_file(output_path);
            }
            Err(e.to_string())
        }
    }
}
