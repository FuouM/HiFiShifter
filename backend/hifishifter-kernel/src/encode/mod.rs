//! Unified export encoding layer: WAV (hound) / MP3 (rusty_mp3) / FLAC (rusty_flac).
//!
//! Design notes: docs/backend/hifishifter-kernel/encode/mod.md

pub mod flac;
pub mod mp3;
pub mod quantize;
pub mod wav;

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

// --- Output description ----------------------------------------------------------

/// Export file format (serialized by serde as a lowercase string).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    #[default]
    Wav,
    Mp3,
    Flac,
}

impl OutputFormat {
    pub fn extension(self) -> &'static str {
        match self {
            OutputFormat::Wav => "wav",
            OutputFormat::Mp3 => "mp3",
            OutputFormat::Flac => "flac",
        }
    }

    pub fn as_name(self) -> &'static str {
        self.extension()
    }

    /// Lenient parse for string fields of persisted settings; the caller applies its default
    /// for invalid values.
    pub fn from_name(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "wav" => Some(OutputFormat::Wav),
            "mp3" => Some(OutputFormat::Mp3),
            "flac" => Some(OutputFormat::Flac),
            _ => None,
        }
    }
}

/// WAV bit depth: 16 / 24-bit integer and 32-bit float.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WavBitDepth {
    I16,
    I24,
    #[default]
    F32,
}

/// FLAC bit depth: rusty_flac supports 8/16/24, the export surface offers 16/24.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlacBitDepth {
    I16,
    #[default]
    I24,
}

/// Dither mode: applies only to integer bit depths (WAV i16/i24, FLAC); ignored for float output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DitherMode {
    #[default]
    None,
    /// TPDF (triangular probability density) dither, 2 LSB peak-to-peak.
    Tpdf,
}

impl DitherMode {
    pub fn as_name(self) -> &'static str {
        match self {
            DitherMode::None => "none",
            DitherMode::Tpdf => "tpdf",
        }
    }

    /// Lenient parse: an invalid value becomes `None`.
    pub fn from_name(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "none" => Some(DitherMode::None),
            "tpdf" => Some(DitherMode::Tpdf),
            _ => None,
        }
    }
}

/// Export channel mode: Mono = (L+R) x 0.5 downmix, done before the encoder fork.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelMode {
    #[default]
    Stereo,
    Mono,
}

impl ChannelMode {
    pub fn as_name(self) -> &'static str {
        match self {
            ChannelMode::Stereo => "stereo",
            ChannelMode::Mono => "mono",
        }
    }

    /// Lenient parse: an invalid value becomes `Stereo`.
    pub fn from_name(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "stereo" => Some(ChannelMode::Stereo),
            "mono" => Some(ChannelMode::Mono),
            _ => None,
        }
    }
}

/// MP3 bitrate mode: CBR is a fixed bitrate (rusty_mp3 `snap_bitrate` snaps it to a legal MPEG
/// tier); VBR is an ffmpeg/LAME-style quality tier (`-q:a`, 0 = best ... 9 = smallest) mapped to a
/// target average bitrate by `rusty_mp3::vbr_quality_index`. Stereo / joint stereo is decided per
/// frame by rusty_mp3 and is not exposed as a user parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "mode",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum Mp3BitrateMode {
    Cbr { bitrate_kbps: u32 },
    Vbr { quality_index: u8 },
}

impl Default for Mp3BitrateMode {
    fn default() -> Self {
        // VBR q2 ~ 190 kbps average, the near-transparent tier accepted in the LAME community.
        Mp3BitrateMode::Vbr { quality_index: 2 }
    }
}

/// MP3 ID3v2 tag; trimmed by [`Mp3Tags::normalized`] before writing, all-empty tags are skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mp3Tags {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub comment: Option<String>,
}

impl Mp3Tags {
    fn trim_opt(value: &Option<String>) -> Option<String> {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    /// Trims whitespace; all fields empty => `None` (the caller skips ID3 writing).
    pub fn normalized(&self) -> Option<Mp3Tags> {
        let tags = Mp3Tags {
            title: Self::trim_opt(&self.title),
            artist: Self::trim_opt(&self.artist),
            album: Self::trim_opt(&self.album),
            comment: Self::trim_opt(&self.comment),
        };
        if tags.title.is_none()
            && tags.artist.is_none()
            && tags.album.is_none()
            && tags.comment.is_none()
        {
            None
        } else {
            Some(tags)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WavEncodeOptions {
    pub bit_depth: WavBitDepth,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Mp3EncodeOptions {
    pub mode: Mp3BitrateMode,
    pub tags: Mp3Tags,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FlacEncodeOptions {
    pub bit_depth: FlacBitDepth,
    pub compression_level: u8,
}

impl Default for FlacEncodeOptions {
    fn default() -> Self {
        // Level 5 = libFLAC/ffmpeg default, the balance of speed and compression.
        FlacEncodeOptions {
            bit_depth: FlacBitDepth::I24,
            compression_level: 5,
        }
    }
}

/// Full export encoding description. The sample rate comes from `MixdownOptions.sample_rate`,
/// not from here.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OutputSpec {
    pub format: OutputFormat,
    pub channel_mode: ChannelMode,
    pub dither: DitherMode,
    pub wav: WavEncodeOptions,
    pub mp3: Mp3EncodeOptions,
    pub flac: FlacEncodeOptions,
}

impl OutputSpec {
    /// Internal rendering (temp files, glue bake): 32-bit float WAV, unaffected by user settings.
    pub fn wav_32f() -> Self {
        Self::default()
    }

    /// Legacy-protocol compatibility: WAV export driven by bit_depth only (16/24 -> integer,
    /// otherwise 32f).
    pub fn wav_legacy(bit_depth: u32) -> Self {
        let mut spec = Self::default();
        spec.wav.bit_depth = match bit_depth {
            16 => WavBitDepth::I16,
            24 => WavBitDepth::I24,
            _ => WavBitDepth::F32,
        };
        spec
    }
}

// --- Extension linkage -----------------------------------------------------------

/// Known replaceable audio extensions (ASCII case-insensitive).
const KNOWN_AUDIO_EXTENSIONS: &[&str] = &["wav", "mp3", "flac"];

/// Replaces / completes the extension of a file name (or the last segment of a relative path)
/// with the target format's. A last segment already ending in wav/mp3/flac is replaced in place;
/// otherwise (no or another extension) the extension is appended. Used to keep the output path in
/// step when the format is switched.
pub fn with_format_extension(file_name: &str, format: OutputFormat) -> String {
    let target = format.extension();
    let lower = file_name.to_ascii_lowercase();
    for ext in KNOWN_AUDIO_EXTENSIONS {
        let suffix = format!(".{ext}");
        // Strictly longer than the suffix, so a bare extension like ".wav" is not taken as a stem.
        if lower.len() > suffix.len() && lower.ends_with(&suffix) {
            let stem = &file_name[..file_name.len() - suffix.len()];
            return format!("{stem}.{target}");
        }
    }
    format!("{file_name}.{target}")
}

// --- Encoder interface -----------------------------------------------------------

/// Export encoding error; `Display` yields the command layer's error code string directly.
#[derive(Debug)]
pub enum EncodeError {
    /// User cancelled (error code `export_cancelled`, as in the existing export-cancel semantics).
    Cancelled,
    /// Invalid parameters or input; carries an error code in the existing style.
    Invalid(String),
    Io(std::io::Error),
}

impl EncodeError {
    pub fn invalid(code: impl Into<String>) -> Self {
        EncodeError::Invalid(code.into())
    }
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EncodeError::Cancelled => write!(f, "export_cancelled"),
            EncodeError::Invalid(code) => write!(f, "{code}"),
            EncodeError::Io(e) => write!(f, "encode_io_failed: {e}"),
        }
    }
}

impl From<std::io::Error> for EncodeError {
    fn from(e: std::io::Error) -> Self {
        EncodeError::Io(e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeSummary {
    pub bytes_written: u64,
}

/// File audio encoder: receives interleaved f32 `[-1, 1]` chunks until
/// [`FileAudioEncoder::finish`].
pub trait FileAudioEncoder {
    /// Pushes interleaved samples (length must be a multiple of the channel count). The
    /// implementation quantizes and encodes; the cancel flag is checked at every chunk boundary.
    fn push(&mut self, interleaved: &[f32]) -> Result<(), EncodeError>;

    /// Ends input and writes the file, returning a summary; on cancel or failure the caller
    /// cleans up the partial file.
    fn finish(self: Box<Self>) -> Result<EncodeSummary, EncodeError>;
}

/// Sample rates MP3 supports (MPEG-2.5 / MPEG-2 / MPEG-1 Layer III tables). 88.2/96/176.4/192
/// kHz are unsupported: the UI corrects them first and this is the hard check behind it.
pub const MP3_SAMPLE_RATES: &[u32] = &[
    8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
];

/// Creates the encoder of the matching format for an [`OutputSpec`].
pub fn create_encoder(
    output_path: &Path,
    spec: &OutputSpec,
    channels: u16,
    sample_rate: u32,
    cancel_flag: Option<Arc<AtomicBool>>,
) -> Result<Box<dyn FileAudioEncoder + Send>, EncodeError> {
    match spec.format {
        OutputFormat::Wav => Ok(Box::new(wav::WavFileEncoder::new(
            output_path,
            &spec.wav,
            spec.dither,
            channels,
            sample_rate,
            cancel_flag,
        )?)),
        OutputFormat::Mp3 => {
            if !MP3_SAMPLE_RATES.contains(&sample_rate) {
                return Err(EncodeError::invalid("mp3_unsupported_sample_rate"));
            }
            Ok(Box::new(mp3::Mp3FileEncoder::new(
                output_path,
                &spec.mp3,
                channels,
                sample_rate,
                cancel_flag,
            )?))
        }
        OutputFormat::Flac => Ok(Box::new(flac::FlacFileEncoder::new(
            output_path,
            &spec.flac,
            spec.dither,
            channels,
            sample_rate,
            cancel_flag,
        )?)),
    }
}

pub fn is_cancelled(flag: &Option<Arc<AtomicBool>>) -> bool {
    flag.as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests;
