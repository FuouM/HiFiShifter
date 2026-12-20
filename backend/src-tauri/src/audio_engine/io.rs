use std::path::Path;
use std::sync::{Arc, Mutex};

use super::resource_manager::DecodeCache;
use super::types::ResampledStereo;

pub(crate) fn linear_resample_interleaved(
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
        let i0 = t_in.floor() as isize;
        let frac = (t_in - (i0 as f64)) as f32;
        let i0 = i0.clamp(0, (in_frames - 1) as isize) as usize;
        let i1 = (i0 + 1).min(in_frames - 1);

        for ch in 0..channels {
            let a = input[i0 * channels + ch];
            let b = input[i1 * channels + ch];
            out[of * channels + ch] = a + (b - a) * frac;
        }
    }

    out
}

pub(crate) fn is_audio_path(path: &Path) -> bool {
    hifishifter_kernel::media::is_media_extension(path)
}

/// Decodes any media file to interleaved f32 PCM (channel count returned as `usize`).
/// A single forward to `media`, where decode tolerance (e.g. RIFF lengths) is unified.
pub(crate) fn decode_audio_f32_interleaved(path: &Path) -> Result<(u32, usize, Vec<f32>), String> {
    hifishifter_kernel::media::decode_media_audio_f32_interleaved(path, None)
        .map(|(sample_rate, channels, pcm)| (sample_rate, channels as usize, pcm))
}

pub(crate) fn decode_resampled_stereo(path: &Path, out_rate: u32) -> Option<ResampledStereo> {
    if !path.exists() {
        return None;
    }

    let (in_rate, in_channels, pcm) = match decode_audio_f32_interleaved(path) {
        Ok(v) => v,
        Err(e) => {
            if hifishifter_kernel::log_policy::probes_enabled() {
                log::error!(
                    "AudioEngine: decode failed: path={} err={} ",
                    path.display(),
                    e
                );
            }
            return None;
        }
    };
    let in_channels = in_channels.max(1);

    // At the same rate, **move** the decoded buffer instead of letting
    // `linear_resample_interleaved` copy it via `input.to_vec()` (1 h stereo is about 1.27 GB,
    // which would double the peak). Across rates, input plus output is inherent to resampling.
    let resampled = if in_rate == out_rate {
        pcm
    } else {
        linear_resample_interleaved(&pcm, in_channels, in_rate, out_rate)
    };

    let stereo: Vec<f32> = if in_channels == 1 {
        let mut out = Vec::with_capacity(resampled.len() * 2);
        for s in &resampled {
            out.push(*s);
            out.push(*s);
        }
        out
    } else if in_channels == 2 {
        resampled
    } else {
        let frames = resampled.len() / in_channels;
        let mut out = Vec::with_capacity(frames * 2);
        for f in 0..frames {
            out.push(resampled[f * in_channels]);
            out.push(resampled[f * in_channels + 1]);
        }
        out
    };

    let frames = stereo.len() / 2;
    Some(ResampledStereo {
        sample_rate: out_rate,
        frames,
        pcm: Arc::new(stereo),
    })
}

pub(crate) fn get_resampled_stereo_cached(
    path: &Path,
    out_rate: u32,
    cache: &Arc<Mutex<DecodeCache>>,
) -> Option<ResampledStereo> {
    if !path.exists() {
        return None;
    }
    let key = (path.to_path_buf(), out_rate);
    if let Ok(mut map) = cache.lock() {
        if let Some(v) = map.get(&key) {
            return Some(v.clone());
        }
    }
    None
}
