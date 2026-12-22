//! Media-file (audio + video container) support via Symphonia, with a hound WAV fast path.
//!
//! Design notes: docs/backend/hifishifter-kernel/media.md

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, Track, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, Tag};
use symphonia::core::units::{Duration, TimeBase};

/// Audio extensions importable as media. Must match the frontend `fileBrowser/fileKinds.ts`
/// (the single source; the app-side `media_extensions_match_frontend` test compares them).
/// MIDI is not included: it has its own import dialog.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "mp3", "flac", "ogg", "oga", "opus", "aac", "m4a", "aif", "aiff", "wma", "ac3", "eac3",
    "ape", "wv", "mp2", "mpa", "dts", "amr",
];

/// Video-container extensions importable by audio track; same policy as [`AUDIO_EXTENSIONS`].
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "flv", "wmv", "ts", "mts", "m2ts", "vob", "mpg",
    "mpeg", "3gp", "3g2", "ogv", "rm", "rmvb",
];

fn ext_equals(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case(ext))
        .unwrap_or(false)
}

pub fn is_audio_extension(path: &Path) -> bool {
    AUDIO_EXTENSIONS.iter().any(|e| ext_equals(path, e))
}

pub fn is_video_extension(path: &Path) -> bool {
    VIDEO_EXTENSIONS.iter().any(|e| ext_equals(path, e))
}

pub fn is_media_extension(path: &Path) -> bool {
    is_audio_extension(path) || is_video_extension(path)
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaAudioStream {
    pub index: usize,
    pub title: Option<String>,
    pub language: Option<String>,
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_sec: f64,
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // video metadata is available for future UI/debug surfaces
pub struct MediaProbe {
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_sec: f64,
    pub total_frames: u64,
    pub waveform_preview: Vec<f32>,
    pub has_video_stream: bool,
    pub container_format: String,
    pub audio_stream_index: usize,
    pub audio_stream_count: usize,
}

/// Shared codec registry: every Symphonia codec enabled in `Cargo.toml`, with
/// FDK AAC replacing the built-in AAC decoder and libopus registered for Opus.
pub fn codec_registry() -> &'static CodecRegistry {
    static REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);

        // Registered after the native codecs on purpose: registration for the
        // same codec id at the same tier replaces the previous decoder, so FDK
        // AAC wins over Symphonia's partial native AAC implementation.
        #[cfg(not(target_family = "wasm"))]
        registry.register_audio_decoder::<symphonia_adapter_fdk_aac::AacDecoder>();
        #[cfg(not(target_family = "wasm"))]
        registry.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
        registry
    })
}

// ─── WAV fast path (hound) ────────────────────────────────────────────────────
//
// All media reads go out from this layer; WAVs try hound first (it reads in blocks, working set
// bounded by block length) and fall back to symphonia only when it cannot open the file or does
// not know the format. Why a hound branch is needed: see the docs page (RIFF length tolerance).

/// Block length (frames) of the WAV fast path; analysis relies on it to keep the working set
/// independent of media length.
const WAV_BLOCK_FRAMES: usize = 8192;

fn is_wav_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(false)
}

/// Opens a WAV. `None` means not a WAV / hound cannot open it / unknown sample format; callers
/// fall back to symphonia (so it gives its own diagnostics instead of being swallowed here).
fn open_wav(path: &Path) -> Option<hound::WavReader<std::io::BufReader<std::fs::File>>> {
    use hound::SampleFormat;

    if !is_wav_path(path) {
        return None;
    }
    let reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return None;
    }
    if !matches!(
        (spec.sample_format, spec.bits_per_sample),
        (SampleFormat::Int, 8)
            | (SampleFormat::Int, 16)
            | (SampleFormat::Int, 24)
            | (SampleFormat::Int, 32)
            | (SampleFormat::Float, 32)
    ) {
        return None;
    }
    Some(reader)
}

/// Frame-count upper bound: `hound::duration()` reads a header field and a corrupt file can claim
/// a huge count, so clamp by file length (per frame: channels × bytes per sample).
fn wav_total_frames(path: &Path, spec: &hound::WavSpec, declared: u32) -> u64 {
    let bytes_per_frame =
        (u64::from(spec.channels.max(1)) * u64::from((spec.bits_per_sample / 8).max(1))).max(1);
    let file_bound = std::fs::metadata(path)
        .map(|meta| meta.len() / bytes_per_frame)
        .unwrap_or(u64::from(declared));
    u64::from(declared).min(file_bound)
}

/// WAV header. `None` = not a WAV / cannot open / stream other than 0 requested (a WAV has one
/// stream; out-of-range requests go to symphonia for an accurate error).
fn wav_media_header(path: &Path, preferred_stream: Option<usize>) -> Option<MediaHeader> {
    if preferred_stream.is_some_and(|index| index != 0) {
        return None;
    }
    let reader = open_wav(path)?;
    let spec = reader.spec();
    let total_frames = wav_total_frames(path, &spec, reader.duration());
    Some(MediaHeader {
        audio_stream_index: 0,
        sample_rate: spec.sample_rate,
        channels: spec.channels,
        total_frames,
        duration_sec: total_frames as f64 / f64::from(spec.sample_rate),
        has_video_stream: false,
        container_format: "wav".to_string(),
        audio_stream_count: 1,
    })
}

fn wav_audio_streams(path: &Path) -> Option<Vec<MediaAudioStream>> {
    let reader = open_wav(path)?;
    let spec = reader.spec();
    let total_frames = wav_total_frames(path, &spec, reader.duration());
    Some(vec![MediaAudioStream {
        index: 0,
        title: None,
        language: None,
        codec: "pcm".to_string(),
        sample_rate: spec.sample_rate,
        channels: spec.channels,
        duration_sec: total_frames as f64 / f64::from(spec.sample_rate),
    }])
}

/// Moves samples one by one and calls back per block. The four sample formats differ only in a
/// conversion function, so the loop is shared: four copies of the accumulate / count / return at
/// limit logic are where a boundary is easiest to miss.
fn stream_wav_samples<S, F>(
    reader: &mut hound::WavReader<std::io::BufReader<std::fs::File>>,
    sample_rate: u32,
    channels: u16,
    max_frames: usize,
    convert: impl Fn(S) -> f32,
    on_frame: &mut F,
) -> Result<(u32, u16, bool), String>
where
    S: hound::Sample,
    F: FnMut(&[f32], u32, u16) -> Result<(), String>,
{
    let channel_count = usize::from(channels.max(1));
    let block_samples = WAV_BLOCK_FRAMES
        .saturating_mul(channel_count)
        .max(channel_count);
    // With a caller limit, cut blocks at it: `decode_media_audio_prefix_f32` promises "at most N
    // frames", and flushing whole blocks would emit almost one block too many.
    let flush_at = if max_frames == usize::MAX {
        block_samples
    } else {
        block_samples.min(
            max_frames
                .max(1)
                .saturating_mul(channel_count)
                .max(channel_count),
        )
    };
    let mut buffer: Vec<f32> = Vec::with_capacity(flush_at);
    let mut emitted_frames = 0usize;

    for sample in reader.samples::<S>() {
        buffer.push(convert(
            sample.map_err(|e| format!("wav decode failed: {e}"))?,
        ));
        if buffer.len() >= flush_at {
            let frames = buffer.len() / channel_count;
            on_frame(&buffer, sample_rate, channels)?;
            emitted_frames = emitted_frames.saturating_add(frames);
            if emitted_frames >= max_frames {
                return Ok((sample_rate, channels, true));
            }
            buffer.clear();
        }
    }

    if !buffer.is_empty() {
        on_frame(&buffer, sample_rate, channels)?;
    }
    Ok((sample_rate, channels, false))
}

/// Streams a WAV decode. `None` = hand over to symphonia; only `Some` is this function's verdict.
fn decode_wav_track_frames_until<F>(
    path: &Path,
    max_frames: usize,
    on_frame: &mut F,
) -> Option<Result<(u32, u16, bool), String>>
where
    F: FnMut(&[f32], u32, u16) -> Result<(), String>,
{
    use hound::SampleFormat;

    let mut reader = open_wav(path)?;
    let spec = reader.spec();
    let (sample_rate, channels) = (spec.sample_rate, spec.channels);

    let result = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Int, 8) => stream_wav_samples(
            &mut reader,
            sample_rate,
            channels,
            max_frames,
            |value: i8| value as f32 / i8::MAX as f32,
            on_frame,
        ),
        (SampleFormat::Int, 16) => stream_wav_samples(
            &mut reader,
            sample_rate,
            channels,
            max_frames,
            |value: i16| value as f32 / i16::MAX as f32,
            on_frame,
        ),
        (SampleFormat::Int, 24) => stream_wav_samples(
            &mut reader,
            sample_rate,
            channels,
            max_frames,
            |value: i32| value as f32 / (1u32 << 23) as f32,
            on_frame,
        ),
        (SampleFormat::Int, 32) => stream_wav_samples(
            &mut reader,
            sample_rate,
            channels,
            max_frames,
            |value: i32| value as f32 / i32::MAX as f32,
            on_frame,
        ),
        // Already f32 WAV: no scaling (hound's Float branch is the raw value).
        _ => stream_wav_samples(
            &mut reader,
            sample_rate,
            channels,
            max_frames,
            |value: f32| value,
            on_frame,
        ),
    };
    Some(result)
}

fn open_format(path: &Path) -> Result<Box<dyn FormatReader>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| format!("symphonia probe failed: {e}"))
}

fn select_audio_track(
    format: &dyn FormatReader,
    preferred: Option<usize>,
) -> Result<(&Track, usize), String> {
    let audio_tracks = || {
        format
            .tracks()
            .iter()
            .filter(|track| track.track_type() == Some(TrackType::Audio))
    };

    if let Some(index) = preferred {
        let track = audio_tracks()
            .nth(index)
            .ok_or_else(|| format!("symphonia: audio stream {index} not found"))?;
        return Ok((track, index));
    }

    let track = format
        .default_track(TrackType::Audio)
        .or_else(|| audio_tracks().next())
        .ok_or_else(|| "symphonia: no audio stream".to_string())?;
    let index = audio_tracks()
        .position(|candidate| candidate.id == track.id)
        .unwrap_or(0);
    Ok((track, index))
}

fn audio_params(track: &Track) -> Result<&AudioCodecParameters, String> {
    track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or_else(|| format!("symphonia: track {} is not an audio track", track.id))
}

fn codec_name(params: &AudioCodecParameters) -> String {
    codec_registry()
        .get_audio_decoder(params.codec)
        .map(|decoder| decoder.codec.info.short_name.to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

fn duration_ticks_to_sec(time_base: Option<TimeBase>, ticks: u64, sample_rate: u32) -> f64 {
    if ticks == 0 {
        return 0.0;
    }

    if let Some(time_base) = time_base {
        return time_base
            .calc_duration(Duration::new(ticks))
            .map(|time| time.as_secs_f64())
            .unwrap_or_else(|| ticks as f64);
    }

    if sample_rate > 0 {
        ticks as f64 / sample_rate as f64
    } else {
        ticks as f64
    }
}

fn track_duration_sec(track: &Track) -> Option<f64> {
    if let (Some(time_base), Some(duration)) = (track.time_base, track.duration) {
        if let Some(time) = time_base.calc_duration(duration) {
            return Some(time.as_secs_f64());
        }
    }

    let sample_rate = audio_params(track).ok()?.sample_rate.unwrap_or(0);
    if sample_rate > 0 {
        if let Some(num_frames) = track.num_frames {
            return Some(num_frames as f64 / sample_rate as f64);
        }
    }

    None
}

/// Measure the selected track's playable duration by walking its packets.
///
/// `Packet::dur` is already gapless/trim-aware (valid frames only), so summing
/// it is preferred. If a demuxer emits packets without durations, fall back to
/// the span between the first PTS and the last PTS + decoded block duration.
fn scan_track_duration_sec(
    format: &mut dyn FormatReader,
    track_id: u32,
    time_base: Option<TimeBase>,
    sample_rate: u32,
) -> Result<f64, String> {
    let mut sum_valid_ticks: u128 = 0;
    let mut first_pts: Option<i64> = None;
    let mut last_end: i128 = 0;

    loop {
        match format.next_packet() {
            Ok(Some(packet)) => {
                if packet.track_id != track_id {
                    continue;
                }

                sum_valid_ticks = sum_valid_ticks.saturating_add(u128::from(packet.dur.get()));
                let pts = packet.pts.get();
                if first_pts.is_none() {
                    first_pts = Some(pts);
                }
                let end = i128::from(pts) + i128::from(packet.block_dur().get());
                last_end = last_end.max(end);
            }
            Ok(None) => break,
            Err(Error::ResetRequired) => {
                return Err("symphonia: decoder reset required while measuring duration".to_string())
            }
            Err(Error::IoError(_)) => break,
            Err(e) => return Err(format!("symphonia packet read failed: {e}")),
        }
    }

    let ticks = if sum_valid_ticks > 0 {
        sum_valid_ticks.min(u128::from(u64::MAX)) as u64
    } else if let Some(first) = first_pts {
        ((last_end - i128::from(first)).max(0) as u128).min(u128::from(u64::MAX)) as u64
    } else {
        0
    };

    Ok(duration_ticks_to_sec(time_base, ticks, sample_rate))
}

struct MediaHeader {
    audio_stream_index: usize,
    sample_rate: u32,
    channels: u16,
    total_frames: u64,
    duration_sec: f64,
    has_video_stream: bool,
    container_format: String,
    audio_stream_count: usize,
}

fn read_media_header(path: &Path, preferred_stream: Option<usize>) -> Result<MediaHeader, String> {
    if let Some(header) = wav_media_header(path, preferred_stream) {
        return Ok(header);
    }

    let mut format = open_format(path)?;

    let container_format = format.format_info().short_name.to_string();
    let has_video_stream = format
        .tracks()
        .iter()
        .any(|track| track.track_type() == Some(TrackType::Video));
    let audio_stream_count = format
        .tracks()
        .iter()
        .filter(|track| track.track_type() == Some(TrackType::Audio))
        .count();

    let (selected_track, audio_stream_index) =
        select_audio_track(format.as_ref(), preferred_stream)?;
    let track = selected_track.clone();
    let params = audio_params(&track)?;
    let sample_rate = params.sample_rate.unwrap_or(0);
    let channels = params
        .channels
        .as_ref()
        .map(|channels| channels.count())
        .unwrap_or(1)
        .max(1) as u16;

    let duration_sec = match track_duration_sec(&track) {
        Some(duration) => duration,
        None => scan_track_duration_sec(format.as_mut(), track.id, track.time_base, sample_rate)?,
    };

    let resolved_sample_rate = if sample_rate > 0 { sample_rate } else { 44100 };
    let total_frames = track.num_frames.unwrap_or_else(|| {
        if duration_sec.is_finite() && duration_sec > 0.0 {
            (duration_sec * resolved_sample_rate as f64)
                .round()
                .max(0.0) as u64
        } else {
            0
        }
    });

    Ok(MediaHeader {
        audio_stream_index,
        sample_rate: resolved_sample_rate,
        channels,
        total_frames,
        duration_sec,
        has_video_stream,
        container_format,
        audio_stream_count,
    })
}

fn find_tag_value(tags: &[Tag], key: &str) -> Option<String> {
    tags.iter()
        .find(|tag| tag.raw.key.eq_ignore_ascii_case(key))
        .map(|tag| tag.raw.value.to_string())
}

fn track_titles(format: &mut dyn FormatReader) -> HashMap<u32, String> {
    let mut metadata = format.metadata();
    let Some(revision) = metadata.skip_to_latest() else {
        return HashMap::new();
    };

    revision
        .per_track
        .iter()
        .filter_map(|per_track| {
            find_tag_value(&per_track.metadata.tags, "title")
                .map(|title| (per_track.track_id as u32, title))
        })
        .collect()
}

pub fn list_audio_streams(path: &Path) -> Result<Vec<MediaAudioStream>, String> {
    // A WAV has one stream; only hound handles an irregular RIFF length (see the section start).
    if let Some(streams) = wav_audio_streams(path) {
        return Ok(streams);
    }

    let mut format = open_format(path)?;
    let tracks: Vec<Track> = format
        .tracks()
        .iter()
        .filter(|track| track.track_type() == Some(TrackType::Audio))
        .cloned()
        .collect();

    if tracks.is_empty() {
        return Ok(Vec::new());
    }

    let titles = track_titles(format.as_mut());

    // Most demuxers expose a duration on the track itself. Only walk the packet
    // stream when at least one audio track is missing one.
    let mut measured_durations: HashMap<u32, f64> = HashMap::new();
    if tracks
        .iter()
        .any(|track| track_duration_sec(track).is_none())
    {
        let mut valid_ticks: HashMap<u32, u128> = HashMap::new();
        loop {
            match format.next_packet() {
                Ok(Some(packet)) => {
                    if tracks.iter().any(|track| track.id == packet.track_id) {
                        let entry = valid_ticks.entry(packet.track_id).or_insert(0);
                        *entry = entry.saturating_add(u128::from(packet.dur.get()));
                    }
                }
                Ok(None) => break,
                Err(Error::IoError(_)) | Err(Error::ResetRequired) => break,
                Err(_) => break,
            }
        }

        for track in &tracks {
            if track_duration_sec(track).is_none() {
                let ticks = valid_ticks.get(&track.id).copied().unwrap_or(0) as u64;
                let sample_rate = audio_params(track)
                    .ok()
                    .and_then(|params| params.sample_rate)
                    .unwrap_or(0);
                measured_durations.insert(
                    track.id,
                    duration_ticks_to_sec(track.time_base, ticks, sample_rate),
                );
            }
        }
    }

    let mut out = Vec::with_capacity(tracks.len());
    for (index, track) in tracks.into_iter().enumerate() {
        let params = match audio_params(&track) {
            Ok(params) => params,
            Err(_) => continue,
        };

        let duration_sec = track_duration_sec(&track)
            .or_else(|| measured_durations.get(&track.id).copied())
            .unwrap_or(0.0);

        out.push(MediaAudioStream {
            index,
            title: titles.get(&track.id).cloned(),
            language: track.language.clone(),
            codec: codec_name(params),
            sample_rate: params.sample_rate.unwrap_or(0),
            channels: params.channels.as_ref().map(|c| c.count()).unwrap_or(0) as u16,
            duration_sec,
        });
    }

    Ok(out)
}

/// Probe the first (or requested) audio stream of a media file.
///
/// When `preview_points > 0`, the complete audio stream is decoded once and a
/// downsampled min/max preview is produced (same behaviour as the WAV path).
/// For header-only calls pass `preview_points = 0`.
pub fn probe_media(
    path: &Path,
    preview_points: usize,
    preferred_stream: Option<usize>,
) -> Option<MediaProbe> {
    let header = read_media_header(path, preferred_stream).ok()?;

    let waveform_preview = if preview_points > 0 {
        compute_preview(path, &header, preview_points)
    } else {
        Vec::new()
    };

    Some(MediaProbe {
        sample_rate: header.sample_rate,
        channels: header.channels,
        duration_sec: header.duration_sec,
        total_frames: header.total_frames,
        waveform_preview,
        has_video_stream: header.has_video_stream,
        container_format: header.container_format,
        audio_stream_index: header.audio_stream_index,
        audio_stream_count: header.audio_stream_count,
    })
}

fn compute_preview(path: &Path, header: &MediaHeader, preview_points: usize) -> Vec<f32> {
    let points = preview_points.max(2);
    let estimated_frames = if header.total_frames > 0 {
        header.total_frames as usize
    } else if header.duration_sec > 0.0 {
        (header.duration_sec * header.sample_rate as f64).max(1.0) as usize
    } else {
        0
    };
    let estimated_samples = estimated_frames.saturating_mul(header.channels.max(1) as usize);

    let mut min_bucket = vec![f32::INFINITY; points];
    let mut max_bucket = vec![f32::NEG_INFINITY; points];
    let mut seen_samples = 0usize;

    let _ = decode_track_frames_until(
        path,
        Some(header.audio_stream_index),
        usize::MAX,
        &mut |frame: &[f32], _rate: u32, ch: u16| {
            let ch = ch.max(1) as usize;
            for &sample in frame.iter().take(frame.len() / ch * ch) {
                let idx = if estimated_samples > 0 {
                    (((seen_samples as u128) * (points as u128)) / (estimated_samples as u128))
                        as usize
                } else {
                    0
                }
                .min(points - 1);
                min_bucket[idx] = min_bucket[idx].min(sample);
                max_bucket[idx] = max_bucket[idx].max(sample);
                seen_samples = seen_samples.saturating_add(1);
            }
            Ok(())
        },
    );

    let mut preview = Vec::with_capacity(points);
    for i in 0..points {
        let min = min_bucket[i];
        let max = max_bucket[i];
        let value = if min.is_finite() && max.is_finite() {
            if max.abs() >= min.abs() {
                max
            } else {
                min
            }
        } else if min.is_finite() {
            min
        } else if max.is_finite() {
            max
        } else {
            0.0
        };
        preview.push(value);
    }
    preview
}

/// Decode the selected audio stream to interleaved f32 PCM.
pub fn decode_media_audio_f32_interleaved(
    path: &Path,
    preferred_stream: Option<usize>,
) -> Result<(u32, u16, Vec<f32>), String> {
    let mut out = Vec::new();
    let (sample_rate, channels, _) =
        decode_track_frames_until(path, preferred_stream, usize::MAX, &mut |frame, _, _| {
            out.extend_from_slice(frame);
            Ok(())
        })?;
    Ok((sample_rate, channels, out))
}

/// Iterate decoded audio frames without accumulating the whole file.
pub fn visit_media_audio_frames<F>(
    path: &Path,
    preferred_stream: Option<usize>,
    mut on_frame: F,
) -> Result<(u32, u16), String>
where
    F: FnMut(&[f32], u32, u16) -> Result<(), String>,
{
    let (sample_rate, channels, _) =
        decode_track_frames_until(path, preferred_stream, usize::MAX, &mut on_frame)?;
    Ok((sample_rate, channels))
}

/// Decode at most `max_frames` sample frames from a media file. Used by the
/// file-browser preview path so clicking a long video never decodes its whole
/// audio track synchronously.
pub fn decode_media_audio_prefix_f32(
    path: &Path,
    preferred_stream: Option<usize>,
    max_frames: usize,
) -> Result<(u32, u16, Vec<f32>), String> {
    let mut out = Vec::new();
    let (sample_rate, channels, _) = decode_track_frames_until(
        path,
        preferred_stream,
        max_frames.max(1),
        &mut |frame, _, _| {
            out.extend_from_slice(frame);
            Ok(())
        },
    )?;
    Ok((sample_rate, channels, out))
}

fn decode_track_frames_until<F>(
    path: &Path,
    preferred_stream: Option<usize>,
    max_frames: usize,
    on_frame: &mut F,
) -> Result<(u32, u16, bool), String>
where
    F: FnMut(&[f32], u32, u16) -> Result<(), String>,
{
    if preferred_stream.is_none_or(|index| index == 0) {
        if let Some(result) = decode_wav_track_frames_until(path, max_frames, on_frame) {
            return result;
        }
    }

    let mut format = open_format(path)?;
    let (selected_track, _) = select_audio_track(format.as_ref(), preferred_stream)?;
    let track = selected_track.clone();
    let params = audio_params(&track)?.clone();

    let mut decoder = codec_registry()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|e| format!("symphonia audio decoder failed: {e}"))?;

    let mut sample_rate = params.sample_rate.unwrap_or(0);
    let declared_channels = params
        .channels
        .as_ref()
        .map(|c| c.count())
        .unwrap_or(1)
        .max(1) as u16;
    // Channel count actually decoded: frames interleave by `spec().channels()` and the return
    // value must match; the container's declared count is only a fallback (nothing decoded yet).
    let mut observed_channels: Option<u16> = None;
    let track_id = track.id;
    let mut emitted_frames = 0usize;
    let mut frame_buf: Vec<f32> = Vec::new();

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(Error::ResetRequired) => {
                return Err("symphonia: decoder reset required".to_string())
            }
            Err(Error::IoError(_)) => break,
            Err(e) => return Err(format!("symphonia packet read failed: {e}")),
        };

        if packet.track_id != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(Error::DecodeError(_)) => continue,
            Err(Error::IoError(_)) => break,
            Err(Error::ResetRequired) => {
                return Err("symphonia: decoder reset required".to_string())
            }
            Err(e) => return Err(format!("symphonia decode failed: {e}")),
        };

        if decoded.is_empty() {
            continue;
        }

        let spec = decoded.spec();
        if sample_rate == 0 {
            sample_rate = spec.rate().max(1);
        }
        let channels = spec.channels().count().max(1) as u16;
        observed_channels = Some(channels);

        frame_buf.clear();
        decoded.copy_to_vec_interleaved::<f32>(&mut frame_buf);

        if !frame_buf.is_empty() {
            on_frame(&frame_buf, sample_rate, channels)?;
            emitted_frames = emitted_frames.saturating_add(frame_buf.len() / channels as usize);
            if emitted_frames >= max_frames {
                return Ok((
                    if sample_rate > 0 { sample_rate } else { 44100 },
                    channels,
                    true,
                ));
            }
        }
    }

    let _ = decoder.finalize();

    Ok((
        if sample_rate > 0 { sample_rate } else { 44100 },
        observed_channels.unwrap_or(declared_channels),
        false,
    ))
}

/// Single-pass sequential decode that harvests the frame ranges given by `windows` on the way.
///
/// Each window is `(start_frame, frame_count)`; the callback receives `(window index, interleaved
/// PCM, channels, sample rate)`. Windows may be unordered, overlap or exceed the file length
/// (unreachable windows get no callback); decoding stops at the end of the last window. Only the
/// window ranges are retained, so memory is independent of file length (rationale: see the docs
/// page).
pub fn visit_media_audio_windows<F>(
    path: &Path,
    preferred_stream: Option<usize>,
    windows: &[(u64, usize)],
    max_frames: usize,
    on_window: &mut F,
) -> Result<usize, String>
where
    F: FnMut(usize, &[f32], u16, u32) -> Result<(), String>,
{
    if windows.is_empty() || max_frames == 0 {
        return Ok(0);
    }

    // Sort by start (keeping the original index; the callback reports the caller's numbering).
    // Unordered input is no error but a sequential scan needs order, so settle it here.
    let mut ordered: Vec<(u64, usize, usize)> = windows
        .iter()
        .enumerate()
        .map(|(index, (start, len))| (*start, *len, index))
        .collect();
    ordered.sort_by_key(|(start, _, _)| *start);

    let mut harvested = 0usize;
    let mut cursor: u64 = 0;
    let mut next = 0usize;
    // Decoded frames not yet consumed by a window, covering `[retained_start, retained_start +
    // frames)`. Windows may overlap, so a decode-cursor-only accumulator would serve the current
    // position's audio for a window whose start was already passed; with a retained buffer every
    // window reads exactly from its own start.
    let mut retained: Vec<f32> = Vec::new();
    let mut retained_start: u64 = 0;
    let mut channels_seen: u16 = 0;

    let result = decode_track_frames_until(
        path,
        preferred_stream,
        max_frames,
        &mut |frame: &[f32], rate: u32, channels: u16| {
            let ch = channels.max(1) as usize;
            let frame_count = frame.len() / ch;
            if frame_count == 0 {
                return Ok(());
            }

            // Channel count changes inside one container (rare): the retained buffer's
            // interleave stride is invalid, so drop it and start over.
            if channels_seen != channels {
                retained.clear();
                retained_start = cursor;
                channels_seen = channels;
            }

            retained.extend_from_slice(&frame[..frame_count * ch]);
            cursor += frame_count as u64;

            while next < ordered.len() {
                let (start, len, index) = ordered[next];
                let end = start.saturating_add(len as u64);
                if end > cursor {
                    break;
                }
                if start < retained_start {
                    // Start already discarded (channel change etc.) ⇒ the window cannot be read
                    // exactly: skip it rather than pass off misaligned audio. The caller sees
                    // "not received" and may only draw safe conclusions.
                    next += 1;
                    continue;
                }
                let from = ((start - retained_start) as usize) * ch;
                let to = from + len * ch;
                if to > retained.len() {
                    next += 1;
                    continue;
                }
                on_window(index, &retained[from..to], channels, rate)?;
                harvested += 1;
                next += 1;
            }

            // Drop the retained prefix no remaining window needs (memory stays length independent).
            let keep_from = if next < ordered.len() {
                ordered[next].0
            } else {
                cursor
            };
            let drop_frames = keep_from.saturating_sub(retained_start) as usize;
            if drop_frames > 0 {
                let drop_samples = (drop_frames * ch).min(retained.len());
                retained.drain(..drop_samples);
                retained_start += (drop_samples / ch) as u64;
            }

            if next >= ordered.len() {
                return Err(WINDOWS_DONE.to_string());
            }
            Ok(())
        },
    );

    match result {
        Ok(_) => Ok(harvested),
        Err(error) if error == WINDOWS_DONE => Ok(harvested),
        Err(error) => Err(error),
    }
}

/// Internal sentinel for [`visit_media_audio_windows`] to end early (never leaks to callers).
const WINDOWS_DONE: &str = "__hifi_windows_done__";

/// Samples window by window using the container's seek ability instead of decoding from frame 0
/// up to the last window. Same semantics as [`visit_media_audio_windows`] (same inputs, callback
/// and original-index reporting); alignment goes by the actual timestamp reported by
/// [`symphonia::core::formats::SeekedTo::actual_ts`] because seek is Coarse. The returned
/// `Vec<Option<u64>>` gives each window's actual start frame (`None` = not obtained). Any
/// failure returns `Err` and the caller falls back to the sequential path: a pure performance
/// optimization with no new failure mode (rationale: see the docs page).
pub fn visit_media_audio_windows_by_seek<F>(
    path: &Path,
    preferred_stream: Option<usize>,
    windows: &[(u64, usize)],
    sample_rate_hint: u32,
    max_decode_frames_per_window: usize,
    on_window: &mut F,
) -> Result<Vec<Option<u64>>, String>
where
    F: FnMut(usize, &[f32], u16, u32) -> Result<(), String>,
{
    if windows.is_empty() {
        return Ok(Vec::new());
    }
    let stride = max_decode_frames_per_window.max(1);

    let mut starts: Vec<Option<u64>> = vec![None; windows.len()];
    // One seek + short decode per window: far simpler than global sorting and planning, and
    // there are only a dozen windows anyway.
    for (index, (start_frame, want_frames)) in windows.iter().enumerate() {
        if *want_frames == 0 {
            continue;
        }
        let mut format = open_format(path)?;
        let (selected_track, _) = select_audio_track(format.as_ref(), preferred_stream)?;
        let track = selected_track.clone();
        let params = audio_params(&track)?.clone();
        let track_id = track.id;
        let codec_rate = params.sample_rate.unwrap_or(sample_rate_hint).max(1);
        // Use the container's own sample rate for the seek timestamp, or positions shift.
        let rate_for_seek = if sample_rate_hint > 0 {
            sample_rate_hint
        } else {
            codec_rate
        };

        // Coarse: landing near the requested point is enough for sampling decisions; we align
        // by the actual timestamp afterwards, better to collect less than to misalign.
        let Some(target_time) = symphonia::core::units::Time::try_from_secs_f64(
            *start_frame as f64 / rate_for_seek as f64,
        ) else {
            return Err("seek target out of range".to_string());
        };
        let Ok(seeked) = format.seek(
            SeekMode::Coarse,
            SeekTo::Time {
                time: target_time,
                track_id: Some(track_id),
            },
        ) else {
            return Err("seek not supported".to_string());
        };

        // Actual landing: use the frame the container reports, never assume the requested one.
        // `actual_ts` is in track-timebase ticks; convert to seconds with Symphonia's own
        // conversion (harder to get wrong than numer/denom), then multiply by the sample rate.
        let seeked_frame = {
            let seconds = track
                .time_base
                .unwrap_or_default()
                .calc_time_saturating(seeked.actual_ts)
                .as_secs_f64();
            if seconds > 0.0 {
                (seconds * codec_rate as f64).round() as u64
            } else {
                0
            }
        };

        let mut decoder = codec_registry()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|e| format!("symphonia audio decoder failed: {e}"))?;

        let start = *start_frame;
        let end = start.saturating_add(*want_frames as u64);
        let mut out: Vec<f32> = Vec::new();
        let mut channels_seen: u16 = 0;
        let mut rate_seen: u32 = 0;
        // Frames of accumulated audio counted from the seek landing (to compute the real start).
        let mut cursor: u64 = seeked_frame;
        let mut first_collected_frame: Option<u64> = None;
        let mut decoded_frames = 0usize;

        'pump: loop {
            let packet = match format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(Error::IoError(_)) => break,
                Err(e) => return Err(format!("symphonia packet read failed: {e}")),
            };
            if packet.track_id != track_id {
                continue;
            }
            let decoded = match decoder.decode(&packet) {
                Ok(decoded) => decoded,
                Err(Error::DecodeError(_)) => continue,
                Err(Error::IoError(_)) => break,
                Err(e) => return Err(format!("symphonia decode failed: {e}")),
            };
            if decoded.is_empty() {
                continue;
            }
            let spec = decoded.spec();
            let channels = spec.channels().count().max(1) as u16;
            let rate = if rate_for_seek > 0 {
                rate_for_seek
            } else {
                codec_rate
            };
            let mut frame_buf: Vec<f32> = Vec::new();
            decoded.copy_to_vec_interleaved::<f32>(&mut frame_buf);
            let ch = channels.max(1) as usize;
            let frame_count = frame_buf.len() / ch;
            if frame_count == 0 {
                continue;
            }
            // A mid-stream channel change (rare) invalidates the collected buffer's stride.
            if channels_seen != 0 && channels_seen != channels {
                break 'pump;
            }
            channels_seen = channels;
            rate_seen = rate;

            // Decide per frame whether to collect; buffer frames are uniform, slice by position.
            for local in 0..frame_count {
                let frame_pos = cursor;
                if frame_pos >= end {
                    break 'pump;
                }
                if frame_pos >= start {
                    if first_collected_frame.is_none() {
                        first_collected_frame = Some(frame_pos);
                    }
                    let base = local * ch;
                    out.extend_from_slice(&frame_buf[base..base + ch]);
                }
                cursor += 1;
            }
            decoded_frames += frame_count;
            if decoded_frames >= stride {
                break;
            }
        }
        let _ = decoder.finalize();

        let Some(first) = first_collected_frame else {
            // No target frame received (seek landed after the window / file shorter): not obtained.
            continue;
        };
        let got_frames = out.len() / channels_seen.max(1) as usize;
        if got_frames == 0 {
            continue;
        }
        starts[index] = Some(first);
        on_window(index, &out, channels_seen, rate_seen)?;
    }

    Ok(starts)
}

/// Extract one audio stream of a media file to a WAV file next to the source.
///
/// The cache file is named `<stem>.hifi_audio_<stream>.wav` and is overwritten
/// on every call so stale extracts can never desynchronize from the source.
pub fn extract_audio_stream_to_wav(path: &Path, stream_index: usize) -> Result<String, String> {
    let probe = probe_media(path, 0, Some(stream_index))
        .ok_or_else(|| format!("symphonia failed to probe stream {stream_index}"))?;
    let sample_rate = probe.sample_rate.max(1);
    let channels = probe.channels.max(1);

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("media");
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = format!("{stem}.hifi_audio_{stream_index}.wav");
    let out_path = parent.join(&file_name);
    let temp_fallback = std::env::temp_dir()
        .join("HiFiShifterMedia")
        .join(&file_name);

    let spec = hound::WavSpec {
        channels: channels.max(1),
        sample_rate: sample_rate.max(1),
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = match hound::WavWriter::create(&out_path, spec) {
        Ok(writer) => writer,
        Err(first_error) => {
            if let Some(temp_parent) = temp_fallback.parent() {
                let _ = std::fs::create_dir_all(temp_parent);
            }
            hound::WavWriter::create(&temp_fallback, spec).map_err(|e| {
                format!(
                    "failed to create {} ({first_error}) and {}: {e}",
                    out_path.display(),
                    temp_fallback.display()
                )
            })?
        }
    };
    let out_path = if out_path.exists() {
        out_path
    } else {
        temp_fallback
    };

    visit_media_audio_frames(path, Some(stream_index), |frame, _sr, _ch| {
        for &sample in frame {
            writer.write_sample(sample).map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .map_err(|e| format!("symphonia stream extraction failed: {e}"))?;

    writer.finalize().map_err(|e| e.to_string())?;
    Ok(out_path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests;
