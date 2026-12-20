//! MP3 encoder (rusty_mp3 1.0.0, pure Rust, Apache-2.0).
//!
//! Key constraint: all frames are buffered in memory and written once after `finish()`, because
//! the Xing/Info header only enters the output queue then. Design notes:
//! docs/backend/hifishifter-kernel/encode/mp3.md

use super::{EncodeError, EncodeSummary, FileAudioEncoder, Mp3BitrateMode, Mp3EncodeOptions};
use crate::encode::is_cancelled;
use id3::TagLike;
use rusty_mp3::{Mp3Encoder, Mp3EncoderConfig};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub struct Mp3FileEncoder {
    encoder: Mp3Encoder,
    channels: u16,
    sample_rate: u32,
    /// Encoded output buffer (including the Xing/Info frame prepended after finish).
    out: Vec<u8>,
    /// Clamped PCM scratch, reused to avoid reallocating on every push.
    scratch: Vec<f32>,
    path: PathBuf,
    cancel_flag: Option<Arc<AtomicBool>>,
    options: Mp3EncodeOptions,
}

impl Mp3FileEncoder {
    pub fn new(
        output_path: &Path,
        options: &Mp3EncodeOptions,
        channels: u16,
        sample_rate: u32,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> Result<Self, EncodeError> {
        let config = match options.mode {
            Mp3BitrateMode::Cbr { bitrate_kbps } => Mp3EncoderConfig {
                bitrate_kbps,
                vbr_quality: None,
            },
            Mp3BitrateMode::Vbr { quality_index } => Mp3EncoderConfig {
                bitrate_kbps: 0,
                vbr_quality: Some(rusty_mp3::vbr_quality_index(f32::from(quality_index))),
            },
        };
        Ok(Self {
            encoder: Mp3Encoder::new(config),
            channels: channels.max(1),
            sample_rate,
            out: Vec::new(),
            scratch: Vec::new(),
            path: output_path.to_path_buf(),
            cancel_flag,
            options: options.clone(),
        })
    }

    /// Drains ready encoded frames. `Again` / `Eof` are not errors: an empty queue during push
    /// gives `Again`, a drained queue after finish gives `Eof`; both mean "no more output for now".
    fn drain(&mut self) {
        loop {
            match self.encoder.next_packet() {
                Ok(packet) => self.out.extend_from_slice(&packet),
                Err(rusty_mp3::error::Error::Again) | Err(rusty_mp3::error::Error::Eof) => break,
                Err(e) => {
                    // A non-drain error (not expected inside the push/pull loop): log it and
                    // stop draining to avoid an endless loop.
                    log::warn!("mp3 next_packet error: {e}");
                    break;
                }
            }
        }
    }
}

impl FileAudioEncoder for Mp3FileEncoder {
    fn push(&mut self, interleaved: &[f32]) -> Result<(), EncodeError> {
        if is_cancelled(&self.cancel_flag) {
            return Err(EncodeError::Cancelled);
        }
        self.scratch.clear();
        self.scratch.reserve(interleaved.len());
        // rusty_mp3 expects input in [-1, 1]; the mix pipeline can overshoot, so clamp first.
        // NaN must be zeroed: `f32::clamp` returns NaN unchanged (see seam.rs) and LAME is unsafe
        // on NaN, producing corrupt frames. Export is the last gate: even if an upstream path
        // missed sanitizing, a bad sample must not reach the file.
        for &sample in interleaved {
            let sample = if sample.is_finite() { sample } else { 0.0 };
            self.scratch.push(sample.clamp(-1.0, 1.0));
        }
        self.encoder
            .push_pcm_f32(&self.scratch, self.channels, self.sample_rate)
            .map_err(|e| EncodeError::invalid(format!("mp3_encode_failed: {e}")))?;
        self.drain();
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<EncodeSummary, EncodeError> {
        if is_cancelled(&self.cancel_flag) {
            return Err(EncodeError::Cancelled);
        }
        self.encoder.finish();
        self.drain();

        // ID3v2 goes before the audio frames; an empty tag is skipped.
        let mut file_bytes = Vec::with_capacity(self.out.len() + 1024);
        if let Some(tags) = self.options.tags.normalized() {
            let mut tag = id3::Tag::default();
            if let Some(title) = &tags.title {
                tag.set_title(title);
            }
            if let Some(artist) = &tags.artist {
                tag.set_artist(artist);
            }
            if let Some(album) = &tags.album {
                tag.set_album(album);
            }
            if let Some(comment) = &tags.comment {
                tag.add_frame(id3::frame::Comment {
                    lang: "eng".to_string(),
                    description: String::new(),
                    text: comment.clone(),
                });
            }
            tag.write_to(&mut file_bytes, id3::Version::Id3v24)
                .map_err(|e| EncodeError::Io(std::io::Error::other(e.to_string())))?;
        }
        file_bytes.extend_from_slice(&self.out);

        std::fs::write(&self.path, &file_bytes).map_err(EncodeError::Io)?;
        Ok(EncodeSummary {
            bytes_written: file_bytes.len() as u64,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::{Mp3BitrateMode, Mp3Tags};

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("hifishifter-mp3-{name}-{}.mp3", std::process::id()))
    }

    /// Stereo interleaved sine (left and right in phase); long enough for CBR to emit many frames.
    fn tone(frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let value = (i as f32 * 0.05).sin() * 0.5;
                [value, value]
            })
            .collect()
    }

    /// After writing, the digest matches the file length and the file starts with an MP3 frame
    /// sync (no ID3 prefix without tags).
    #[test]
    fn encodes_pcm_to_a_playable_mp3() {
        let path = temp_path("basic");
        let _ = std::fs::remove_file(&path);
        let options = Mp3EncodeOptions {
            mode: Mp3BitrateMode::Cbr { bitrate_kbps: 128 },
            tags: Mp3Tags::default(),
        };
        let mut encoder = Mp3FileEncoder::new(&path, &options, 2, 48_000, None).unwrap();
        encoder.push(&tone(48_000)).unwrap();
        let summary = Box::new(encoder).finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(summary.bytes_written, bytes.len() as u64);
        // 11-bit all-ones frame sync: after 0xFF the top 3 bits are 111.
        assert!(bytes.len() > 2, "output too short: {} bytes", bytes.len());
        assert_eq!(bytes[0], 0xFF, "no frame sync: {:02X?}", &bytes[..4]);
        assert_eq!(bytes[1] & 0xE0, 0xE0, "no frame sync: {:02X?}", &bytes[..4]);
    }

    /// A non-empty tag is written as an ID3v2 header in front of the file.
    #[test]
    fn a_non_empty_tag_is_written_as_an_id3v2_header() {
        let path = temp_path("tagged");
        let _ = std::fs::remove_file(&path);
        let options = Mp3EncodeOptions {
            mode: Mp3BitrateMode::Vbr { quality_index: 2 },
            tags: Mp3Tags {
                title: Some("HiFi".to_string()),
                artist: Some("Shifter".to_string()),
                ..Default::default()
            },
        };
        let mut encoder = Mp3FileEncoder::new(&path, &options, 2, 44_100, None).unwrap();
        encoder.push(&tone(44_100)).unwrap();
        Box::new(encoder).finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(&bytes[..3], b"ID3");
    }

    /// A cancel flag set before push returns `Cancelled` at once and writes no data.
    #[test]
    fn a_cancelled_encoder_refuses_to_push() {
        let path = temp_path("cancel");
        let _ = std::fs::remove_file(&path);
        let cancel = Arc::new(AtomicBool::new(true));
        let mut encoder =
            Mp3FileEncoder::new(&path, &Mp3EncodeOptions::default(), 2, 44_100, Some(cancel))
                .unwrap();
        assert!(matches!(
            encoder.push(&[0.5, 0.5]),
            Err(EncodeError::Cancelled)
        ));
        let _ = std::fs::remove_file(&path);
    }
}
