use std::path::Path;

/// Decodes any media file to interleaved f32 PCM.
///
/// Only forwards to `media`: a second conversion path would let sample scaling (i16 divided
/// by 32767 or 32768) silently diverge.
pub fn decode_audio_f32_interleaved(path: &Path) -> Result<(u32, u16, Vec<f32>), String> {
    if path.as_os_str().is_empty() {
        return Err("empty path".to_string());
    }

    crate::media::decode_media_audio_f32_interleaved(path, None)
}

#[derive(Debug)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub total_frames: u64, // exact frame count
    pub duration_sec: f64, // kept for compatibility, derived from frames
    /// Source channel count (0 = unknown; known on every path except the symphonia fallback).
    pub channels: u16,
    pub waveform_preview: Vec<f32>,
}

pub fn try_read_wav_info(path: &Path, preview_points: usize) -> Option<WavInfo> {
    // Prefer WAV fast-path via hound.
    if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(false)
    {
        if let Some(info) = try_read_wav_info_hound(path, preview_points) {
            return Some(info);
        }
    }

    crate::media::probe_media(path, preview_points, None).map(|probe| WavInfo {
        sample_rate: probe.sample_rate,
        total_frames: probe.total_frames,
        duration_sec: probe.duration_sec,
        channels: probe.channels,
        waveform_preview: probe.waveform_preview,
    })
}

/// Fast read of sample_rate / total_frames / duration_sec only; no waveform_preview.
pub fn try_read_audio_header_only(path: &Path) -> Option<WavInfo> {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(false)
    {
        if let Some(info) = try_read_wav_info_hound(path, 0) {
            return Some(info);
        }
    }

    crate::media::probe_media(path, 0, None).map(|probe| WavInfo {
        sample_rate: probe.sample_rate,
        total_frames: probe.total_frames,
        duration_sec: probe.duration_sec,
        channels: probe.channels,
        waveform_preview: vec![],
    })
}

fn try_read_wav_info_hound(path: &Path, preview_points: usize) -> Option<WavInfo> {
    use hound::{SampleFormat, WavReader};

    let mut reader = WavReader::open(path).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return None;
    }

    // hound::duration() is frames per channel, i.e. total_frames directly.
    let total_frames = reader.duration() as u64;
    let duration_sec = total_frames as f64 / spec.sample_rate as f64;
    // total_samples drives the preview stride (iterates per sample, all channels).
    let total_samples = total_frames as usize * spec.channels as usize;

    let preview_len = preview_points.max(2);
    let mut preview = vec![0.0f32; preview_len];
    if total_frames == 0 || preview_points == 0 {
        return Some(WavInfo {
            sample_rate: spec.sample_rate,
            total_frames,
            duration_sec,
            channels: spec.channels,
            waveform_preview: if preview_points == 0 { vec![] } else { preview },
        });
    }

    // Reset reader by reopening (hound doesn't support seek on all readers reliably).
    let step = (total_samples / preview_len).max(1);

    let mut idx = 0usize;
    let mut current_max = 0.0f32;
    let mut count = 0usize;

    let mut push_abs = |s: f32| {
        let a = s.abs();
        if a > current_max {
            current_max = a;
        }
        count += 1;
        if count >= step {
            preview[idx] = current_max;
            idx += 1;
            current_max = 0.0;
            count = 0;
        }
        idx < preview_len
    };

    match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Int, 16) => {
            let scale = 1.0 / (i16::MAX as f32);
            for s in reader.samples::<i16>() {
                let v = s.ok()? as f32 * scale;
                if !push_abs(v) {
                    break;
                }
            }
        }
        (SampleFormat::Int, 24) => {
            // hound returns 24-bit PCM as sign-extended i32 in range [-2^23, 2^23-1].
            // Normalizing by i32::MAX would scale by ~1/256 and make waveform/audio nearly silent.
            let scale = 1.0 / ((1u32 << 23) as f32);
            for s in reader.samples::<i32>() {
                let v = s.ok()? as f32 * scale;
                if !push_abs(v) {
                    break;
                }
            }
        }
        (SampleFormat::Int, 32) => {
            let scale = 1.0 / (i32::MAX as f32);
            for s in reader.samples::<i32>() {
                let v = s.ok()? as f32 * scale;
                if !push_abs(v) {
                    break;
                }
            }
        }
        (SampleFormat::Float, 32) => {
            for s in reader.samples::<f32>() {
                let v = s.ok()?;
                if !push_abs(v) {
                    break;
                }
            }
        }
        _ => return None,
    }

    Some(WavInfo {
        sample_rate: spec.sample_rate,
        total_frames,
        duration_sec,
        channels: spec.channels,
        waveform_preview: preview,
    })
}

// ─── File content fingerprint (detects external modification) ────────────────

/// Lightweight content fingerprint of a source file (FNV-1a 64-bit).
///
/// Hashes the first 64 KB + last 64 KB (the whole file if under 128 KB). Used on window focus
/// to tell real content changes from metadata-only ones (e.g. cloud-sync timestamp rewrites).
pub fn compute_file_fingerprint(path: &Path) -> Option<u64> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();

    const HEAD_TAIL_BYTES: u64 = 64 * 1024; // 64 KB

    let mut h: u64 = 14695981039346656037u64;
    let mut buf = vec![0u8; HEAD_TAIL_BYTES as usize];
    let mut hasher = |data: &[u8]| {
        for &b in data {
            h ^= b as u64;
            h = h.wrapping_mul(1099511628211u64);
        }
    };

    // Mix in the total file length.
    hasher(&file_len.to_le_bytes());

    if file_len <= HEAD_TAIL_BYTES * 2 {
        let mut full = Vec::new();
        file.read_to_end(&mut full).ok()?;
        hasher(&full);
    } else {
        let n = file.read(&mut buf).ok()?;
        hasher(&buf[..n]);

        let seek_pos = file_len.saturating_sub(HEAD_TAIL_BYTES);
        std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(seek_pos)).ok()?;
        let n = file.read(&mut buf).ok()?;
        hasher(&buf[..n]);
    }

    Some(h)
}
