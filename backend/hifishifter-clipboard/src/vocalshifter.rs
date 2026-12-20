//! VocalShifter clipboard parsing, shared by the app and the plugin.
//!
//! Design notes: docs/backend/hifishifter-clipboard/vocalshifter.md

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Each record is 0x80 bytes (16 little-endian f64).
const RECORD_SIZE: usize = 0x80;
const CENTS_TO_MIDI: f64 = 1.0 / 100.0;

/// Maximum clipboard file size in bytes (64 MiB).
pub const MAX_CLIPBOARD_BYTES: u64 = 64 * 1024 * 1024;

/// Clipboard file kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VsClipboardKind {
    /// `.clb`: plain parameter-line data.
    PitchData,
    /// `.clb.vshp` / `.clb.vsp`: a VocalShifter project file.
    Project,
}

impl VsClipboardKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            VsClipboardKind::PitchData => "pitch_data",
            VsClipboardKind::Project => "project",
        }
    }
}

/// One clipboard sample point; field order matches the `.clb` record offsets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VsClipboardPoint {
    pub time_sec: f64,
    pub disabled: bool,
    pub midi_pitch: f32,
    /// FRM (cents offset from the original formant, 0 = none).
    pub formant_cents: f64,
    /// VOL (gain factor, 1.0 = 0 dB).
    pub volume: f64,
    /// PAN (-1.0 = left, 0.0 = center, 1.0 = right).
    pub pan: f64,
    /// DYN (dynamics edit factor).
    pub dyn_edit: f64,
    /// BRE (breathiness, raw value -10000..10000).
    pub breathiness: f64,
}

/// Distinguishable parse failure causes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VsClipboardError {
    /// `vocalshifter_tmp` is missing: the user never copied in VocalShifter.
    TempDirMissing,
    /// The directory exists but has no candidate file.
    NoCandidateFile,
    /// Reading the file failed (permissions, in use, stale path).
    Unreadable { path: String, message: String },
    /// Not a valid `.clb` record stream.
    InvalidFormat { detail: String },
}

impl VsClipboardError {
    /// Stable error code; the frontend picks its text by it, never by the message.
    pub fn code(&self) -> &'static str {
        match self {
            VsClipboardError::TempDirMissing | VsClipboardError::NoCandidateFile => {
                "clipboard_not_found"
            }
            VsClipboardError::Unreadable { .. } => "clipboard_io_error",
            VsClipboardError::InvalidFormat { .. } => "clipboard_invalid_format",
        }
    }

    /// One-line diagnostic description (not user-facing text).
    pub fn detail(&self) -> String {
        match self {
            VsClipboardError::TempDirMissing => {
                "the VocalShifter clipboard directory does not exist".to_string()
            }
            VsClipboardError::NoCandidateFile => {
                "the VocalShifter clipboard directory has no candidate file".to_string()
            }
            VsClipboardError::Unreadable { path, message } => {
                format!("cannot read {path}: {message}")
            }
            VsClipboardError::InvalidFormat { detail } => format!("invalid .clb: {detail}"),
        }
    }
}

/// Candidate file names (the most recently modified one wins).
const CANDIDATES: [(&str, VsClipboardKind); 6] = [
    ("vocalshifter_tr.clb.vshp", VsClipboardKind::Project),
    ("vocalshifter_le_tr.clb.vshp", VsClipboardKind::Project),
    ("vocalshifter_tr.clb.vsp", VsClipboardKind::Project),
    ("vocalshifter_le_tr.clb.vsp", VsClipboardKind::Project),
    ("vocalshifter_id.clb", VsClipboardKind::PitchData),
    ("vocalshifter_le_id.clb", VsClipboardKind::PitchData),
];

/// Finds the newest clipboard file in the default temp directory.
pub fn find_latest() -> Result<(PathBuf, VsClipboardKind), VsClipboardError> {
    find_latest_in(&std::env::temp_dir().join("vocalshifter_tmp"))
}

/// Finds the newest clipboard file in a directory (tests and diagnostics).
pub fn find_latest_in(dir: &Path) -> Result<(PathBuf, VsClipboardKind), VsClipboardError> {
    if !dir.is_dir() {
        return Err(VsClipboardError::TempDirMissing);
    }
    let mut best: Option<(PathBuf, VsClipboardKind, SystemTime)> = None;
    for (name, kind) in CANDIDATES {
        let path = dir.join(name);
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        match &best {
            None => best = Some((path, kind, modified)),
            Some((_, _, previous)) if modified > *previous => {
                best = Some((path, kind, modified));
            }
            _ => {}
        }
    }
    best.map(|(path, kind, _)| (path, kind))
        .ok_or(VsClipboardError::NoCandidateFile)
}

/// Parses a `.clb` record stream.
pub fn parse(path: &Path) -> Result<Vec<VsClipboardPoint>, VsClipboardError> {
    let meta = fs::metadata(path).map_err(|error| VsClipboardError::Unreadable {
        path: path.display().to_string(),
        message: error.to_string(),
    })?;
    if meta.len() > MAX_CLIPBOARD_BYTES {
        return Err(VsClipboardError::InvalidFormat {
            detail: format!(
                "file size {} exceeds the {} byte budget",
                meta.len(),
                MAX_CLIPBOARD_BYTES
            ),
        });
    }
    let data = fs::read(path).map_err(|error| VsClipboardError::Unreadable {
        path: path.display().to_string(),
        message: error.to_string(),
    })?;
    parse_bytes(&data)
}

/// Parses `.clb` bytes (lets tests build records directly).
pub fn parse_bytes(data: &[u8]) -> Result<Vec<VsClipboardPoint>, VsClipboardError> {
    if !data.len().is_multiple_of(RECORD_SIZE) {
        return Err(VsClipboardError::InvalidFormat {
            detail: format!(
                "file size {} is not a multiple of {}",
                data.len(),
                RECORD_SIZE
            ),
        });
    }
    let read_f64 = |record: &[u8], offset: usize| -> f64 {
        f64::from_le_bytes(record[offset..offset + 8].try_into().unwrap_or([0u8; 8]))
    };
    let mut out = Vec::with_capacity(data.len() / RECORD_SIZE);
    for record in data.chunks_exact(RECORD_SIZE) {
        out.push(VsClipboardPoint {
            time_sec: read_f64(record, 0),
            disabled: (read_f64(record, 8) - 1.0).abs() < 1e-9,
            midi_pitch: (read_f64(record, 16) * CENTS_TO_MIDI) as f32,
            formant_cents: read_f64(record, 24),
            volume: read_f64(record, 32),
            pan: read_f64(record, 40),
            dyn_edit: read_f64(record, 48),
            breathiness: read_f64(record, 64),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
