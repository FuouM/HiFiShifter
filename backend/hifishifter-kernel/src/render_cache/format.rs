//! `.hsrc` render-cache file format (encode / decode / verify).
//!
//! Design notes: docs/backend/hifishifter-kernel/render_cache/format.md

use std::io::{self, Read, Write};

/// File magic.
pub const MAGIC: [u8; 4] = *b"HSRC";
/// Format version (kept in step with the `render_cache/v{N}` directory generation).
pub const FORMAT_VERSION: u16 = 1;
/// Fixed header length (bytes before the take id).
pub const FIXED_HEADER_LEN: usize = 64;

const FLAG_SECONDARY: u8 = 0b0000_0001;
const FLAG_TAKE_ID: u8 = 0b0000_0010;

/// Samples converted per pass (32 KB buffer).
const CHUNK_FRAMES: usize = 8 * 1024;
const CHUNK_BYTES: usize = CHUNK_FRAMES * 4;

/// Cache entry kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// Whole-clip render result (may carry a breath stem).
    Rendered = 0,
    /// Deprecated HiFiGAN tension variant. The discriminant `1` is kept as a placeholder and is
    /// never written; `from_u8` returns `None` for it.
    DeprecatedTension = 1,
    /// Standalone breath-noise stem (reusable when the formant changes).
    Noise = 2,
}

impl EntryKind {
    /// On-disk subdirectory name.
    pub fn dir_name(self) -> &'static str {
        match self {
            EntryKind::Rendered => "rendered",
            EntryKind::DeprecatedTension => "tension",
            EntryKind::Noise => "noise",
        }
    }

    /// Chinese display name (used by the statistics panel).
    pub fn display_name(self) -> &'static str {
        match self {
            EntryKind::Rendered => "合成渲染",
            EntryKind::DeprecatedTension => "张力变体（已废弃）",
            EntryKind::Noise => "气声噪声",
        }
    }

    fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(EntryKind::Rendered),
            // 1 was the deprecated tension variant: None, so old files are ignored, not corrupt.
            1 => None,
            2 => Some(EntryKind::Noise),
            _ => None,
        }
    }
}

/// Header metadata (only the fields callers need).
///
/// The remaining fields (key hash, project id, pipeline fingerprint, lengths, checksum) are
/// verified while parsing and not kept afterwards, so there are no dead fields.
#[derive(Debug, Clone)]
pub struct EntryHeader {
    pub kind: EntryKind,
    pub sample_rate: u32,
    pub frames: u32,
    pub take_id: Option<String>,
}

/// A complete entry read from disk.
#[derive(Debug, Clone)]
pub struct LoadedEntry {
    pub header: EntryHeader,
    /// Primary stem (interleaved stereo).
    pub primary: Vec<f32>,
    /// Second stem (breath noise, `Rendered` only).
    pub secondary: Option<Vec<f32>>,
}

/// Computes the payload checksum (both stems mixed in order).
pub fn checksum_of(primary: &[f32], secondary: Option<&[f32]>) -> u32 {
    let mut hasher = blake3::Hasher::new();
    update_hasher(&mut hasher, primary);
    if let Some(secondary) = secondary {
        update_hasher(&mut hasher, secondary);
    }
    truncate_hash(&hasher.finalize())
}

fn truncate_hash(hash: &blake3::Hash) -> u32 {
    let bytes = hash.as_bytes();
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn update_hasher(hasher: &mut blake3::Hasher, data: &[f32]) {
    let mut buf = [0u8; CHUNK_BYTES];
    for chunk in data.chunks(CHUNK_FRAMES) {
        for (i, value) in chunk.iter().enumerate() {
            buf[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        hasher.update(&buf[..chunk.len() * 4]);
    }
}

fn write_samples<W: Write>(writer: &mut W, data: &[f32]) -> io::Result<()> {
    let mut buf = [0u8; CHUNK_BYTES];
    for chunk in data.chunks(CHUNK_FRAMES) {
        for (i, value) in chunk.iter().enumerate() {
            buf[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        writer.write_all(&buf[..chunk.len() * 4])?;
    }
    Ok(())
}

/// Reads `frames * 2` f32 values and mixes the raw bytes into the checksum.
fn read_samples<R: Read>(
    reader: &mut R,
    frames: u32,
    hasher: &mut blake3::Hasher,
) -> io::Result<Vec<f32>> {
    let total = frames as usize * 2;
    let mut out: Vec<f32> = Vec::with_capacity(total);
    let mut buf = [0u8; CHUNK_BYTES];
    let mut remaining = total;

    while remaining > 0 {
        let want = remaining.min(CHUNK_FRAMES) * 4;
        reader.read_exact(&mut buf[..want])?;
        hasher.update(&buf[..want]);
        for i in 0..remaining.min(CHUNK_FRAMES) {
            let b = &buf[i * 4..i * 4 + 4];
            out.push(f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        }
        remaining -= remaining.min(CHUNK_FRAMES);
    }

    Ok(out)
}

/// Writes a complete entry (header + payload).
///
/// `primary` / `secondary` are interleaved stereo; the checksum is computed here with
/// [`checksum_of`] so callers cannot drift from its definition.
pub fn write_entry<W: Write>(
    writer: &mut W,
    kind: EntryKind,
    sample_rate: u32,
    param_hash: u64,
    project_id: u64,
    pipeline_version: u32,
    take_id: Option<&str>,
    primary: &[f32],
    secondary: Option<&[f32]>,
) -> io::Result<()> {
    let frames = (primary.len() / 2) as u32;
    let stems: u8 = if secondary.is_some() { 2 } else { 1 };
    let payload_bytes = ((primary.len() + secondary.map(|s| s.len()).unwrap_or(0)) * 4) as u64;
    let checksum = checksum_of(primary, secondary);
    let take_bytes = take_id.map(|s| s.as_bytes()).unwrap_or(&[]);

    let mut flags: u8 = 0;
    if secondary.is_some() {
        flags |= FLAG_SECONDARY;
    }
    if take_id.is_some() {
        flags |= FLAG_TAKE_ID;
    }

    let header_len = (FIXED_HEADER_LEN + take_bytes.len()) as u32;
    let mut head = [0u8; FIXED_HEADER_LEN];
    head[0..4].copy_from_slice(&MAGIC);
    head[4..6].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
    head[6] = kind as u8;
    head[7] = flags;
    head[8..12].copy_from_slice(&sample_rate.to_le_bytes());
    head[12..16].copy_from_slice(&frames.to_le_bytes());
    head[16] = stems;
    head[24..32].copy_from_slice(&param_hash.to_le_bytes());
    head[32..40].copy_from_slice(&project_id.to_le_bytes());
    head[40..44].copy_from_slice(&pipeline_version.to_le_bytes());
    head[44..48].copy_from_slice(&header_len.to_le_bytes());
    head[48..56].copy_from_slice(&payload_bytes.to_le_bytes());
    head[56..60].copy_from_slice(&checksum.to_le_bytes());
    head[60..62].copy_from_slice(&(take_bytes.len() as u16).to_le_bytes());

    writer.write_all(&head)?;
    if !take_bytes.is_empty() {
        writer.write_all(take_bytes)?;
    }
    write_samples(writer, primary)?;
    if let Some(secondary) = secondary {
        write_samples(writer, secondary)?;
    }
    Ok(())
}

/// Reads and verifies an entry.
///
/// # Parameters
/// - `expected_param_hash`: key hash the caller expects. A mismatch means file name and content
///   disagree (hash collision or manual rename): treated as corrupt, re-render rather than play
///   wrong audio.
/// - `expected_sample_rate`: 0 skips the check.
/// - `expected_pipeline_version`: render pipeline fingerprint; old entries are rejected after an
///   implementation change (double safety with the fingerprint in the key hash).
/// - `verify_checksum`: whether to verify the payload (length and header checks always run).
/// - `max_payload_bytes`: cap on the header-declared payload length. `frames` and
///   `payload_bytes` come from the unverified header, so two self-consistent garbage values would
///   trigger a huge allocation (allocation failure aborts the process). Pass the file length when
///   reading from disk; `None` is only for self-consistent in-memory data (tests).
pub fn read_entry<R: Read>(
    reader: &mut R,
    expected_param_hash: u64,
    expected_sample_rate: u32,
    expected_pipeline_version: u32,
    verify_checksum: bool,
    max_payload_bytes: Option<u64>,
) -> io::Result<LoadedEntry> {
    let mut head = [0u8; FIXED_HEADER_LEN];
    reader.read_exact(&mut head)?;

    if head[0..4] != MAGIC {
        return Err(invalid("magic mismatch"));
    }
    let format_version = u16::from_le_bytes([head[4], head[5]]);
    if format_version != FORMAT_VERSION {
        return Err(invalid("format version mismatch"));
    }
    let kind = EntryKind::from_u8(head[6]).ok_or_else(|| invalid("unknown entry kind"))?;
    let flags = head[7];
    let sample_rate = u32::from_le_bytes([head[8], head[9], head[10], head[11]]);
    let frames = u32::from_le_bytes([head[12], head[13], head[14], head[15]]);
    let stems = head[16];
    let param_hash = u64::from_le_bytes(head[24..32].try_into().unwrap());
    let pipeline_version = u32::from_le_bytes(head[40..44].try_into().unwrap());
    let header_len = u32::from_le_bytes(head[44..48].try_into().unwrap());
    let payload_bytes = u64::from_le_bytes(head[48..56].try_into().unwrap());
    let checksum = u32::from_le_bytes(head[56..60].try_into().unwrap());
    let take_id_len = u16::from_le_bytes([head[60], head[61]]) as usize;

    if param_hash != expected_param_hash {
        return Err(invalid("param hash mismatch"));
    }
    if expected_sample_rate != 0 && sample_rate != expected_sample_rate {
        return Err(invalid("sample rate mismatch"));
    }
    if pipeline_version != expected_pipeline_version {
        return Err(invalid("pipeline version mismatch"));
    }
    if frames == 0 || stems == 0 || stems > 2 {
        return Err(invalid("invalid frame/stem count"));
    }
    if (flags & FLAG_SECONDARY != 0) != (stems == 2) {
        return Err(invalid("stem flag/count mismatch"));
    }
    let expected_payload = frames as u64 * 2 * stems as u64 * 4;
    if payload_bytes != expected_payload {
        return Err(invalid("payload length mismatch"));
    }
    // Must run before any allocation: a header declaring a payload larger than the file is
    // corrupt, and the checksum cannot catch it because nothing has been read yet.
    if let Some(max) = max_payload_bytes {
        if payload_bytes > max {
            return Err(invalid("payload length exceeds file size"));
        }
    }
    if header_len as usize != FIXED_HEADER_LEN + take_id_len {
        return Err(invalid("header length mismatch"));
    }

    let take_id = if flags & FLAG_TAKE_ID != 0 && take_id_len > 0 {
        let mut buf = vec![0u8; take_id_len];
        reader.read_exact(&mut buf)?;
        Some(String::from_utf8(buf).map_err(|_| invalid("take id is not utf-8"))?)
    } else {
        None
    };

    let mut hasher = blake3::Hasher::new();
    let primary = read_samples(reader, frames, &mut hasher)?;
    let secondary = if stems == 2 {
        Some(read_samples(reader, frames, &mut hasher)?)
    } else {
        None
    };

    if verify_checksum {
        let actual = truncate_hash(&hasher.finalize());
        if actual != checksum {
            return Err(invalid("checksum mismatch"));
        }
    }

    Ok(LoadedEntry {
        header: EntryHeader {
            kind,
            sample_rate,
            frames,
            take_id,
        },
        primary,
        secondary,
    })
}

/// Reads only the header (for scans/statistics; the payload is not loaded).
///
/// Returns `(kind, sample_rate, frames, param_hash, project_id, pipeline_version)`.
pub fn read_header_only<R: Read>(
    reader: &mut R,
) -> io::Result<(EntryKind, u32, u32, u64, u64, u32)> {
    let mut head = [0u8; FIXED_HEADER_LEN];
    reader.read_exact(&mut head)?;
    if head[0..4] != MAGIC {
        return Err(invalid("magic mismatch"));
    }
    if u16::from_le_bytes([head[4], head[5]]) != FORMAT_VERSION {
        return Err(invalid("format version mismatch"));
    }
    let kind = EntryKind::from_u8(head[6]).ok_or_else(|| invalid("unknown entry kind"))?;
    let sample_rate = u32::from_le_bytes([head[8], head[9], head[10], head[11]]);
    let frames = u32::from_le_bytes([head[12], head[13], head[14], head[15]]);
    let param_hash = u64::from_le_bytes(head[24..32].try_into().unwrap());
    let project_id = u64::from_le_bytes(head[32..40].try_into().unwrap());
    let pipeline_version = u32::from_le_bytes(head[40..44].try_into().unwrap());
    Ok((
        kind,
        sample_rate,
        frames,
        param_hash,
        project_id,
        pipeline_version,
    ))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("hsrc: {message}"))
}

#[cfg(test)]
mod tests;
